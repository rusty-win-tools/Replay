using System.Text.Json;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private ReplayView? replay;

    private void BuildPages()
    {
        replay = new ReplayView(this);
        replay.Build();
        CanClosePreviewAsync = replay.CanCloseAsync;
        ReceivePathsAsync = replay.ReceiveAsync;
    }

    partial void OnPreviewClosed() => replay?.Close();

    private sealed partial class ReplayView(MainWindow owner)
    {
        private sealed record Target(ulong Id, string Title, string App, uint Pid)
        {
            public string Display => $"{App}   ·   {Pid}     {Title}";
        }

        private sealed record Live(int[] Size, double Seconds, double Elapsed, long Bytes, long Limit, bool Short,
            double Fps, bool Shortcut, ulong Serial, int Idle, string? Picture);

        private sealed record Movie(ulong Id, string Label, int Count, int Fps, int[] Size, int First, int Last, bool Modified, long Bytes);

        private sealed record Receipt(string Path, double Seconds, int Frames, long Bytes)
        {
            public string Display => $"{System.IO.Path.GetFileName(Path)}    ·    {Seconds:0.00} s    ·    {Frames} frames    ·    {Bytes / 1048576d:0.00} MiB";
        }

        private sealed record Snapshot(Target? Selected, bool Recording, Live? Live, bool Take, bool Unsaved, bool Reviewing,
            Movie? Editor, double? Saving, ulong Revision, Receipt? Recent, string Problem, double TakeSeconds, bool MarkedTake);

        private static readonly JsonSerializerOptions Json = new() { PropertyNameCaseInsensitive = true };
        private readonly DispatcherTimer polling = new() { Interval = TimeSpan.FromMilliseconds(170) };
        private readonly List<Action<Snapshot>> bindings = [];
        private readonly TextBlock target = Heading("Choose one application window");
        private readonly TextBlock targetInfo = Hint("No window selected. Nothing is captured on launch.");
        private readonly TextBlock monitor = Hint("Choose a window and start capture for a live preview.");
        private readonly TextBlock meter = Hint("0 / 256 MiB  ·  Compressed history stays in memory.");
        private readonly TextBlock telemetry = Hint("Silent Motion JPEG  ·  SDR  ·  Windows Graphics Capture");
        private readonly TextBlock takeInfo = Hint("");
        private readonly Image liveImage = new();
        private readonly ProgressBar capacity = new() { Maximum = 1 };
        private readonly ProgressBar fullness = new() { Maximum = 1 };
        private readonly ComboBox duration = Choice("History", "30 seconds", "60 seconds");
        private readonly ComboBox rate = Choice("Frame rate", "15 fps", "24 fps", "30 fps");
        private readonly ComboBox size = Choice("Maximum size", "480p", "720p", "1080p");
        private readonly Slider quality = new() { Header = "JPEG quality · 80", Minimum = 55, Maximum = 95, StepFrequency = 1, Value = 80 };
        private readonly CheckBox cursor = new() { Content = "Include cursor", IsChecked = true };
        private readonly TextBlock folderText = Hint("Loading save folder…");
        private readonly TextBox search = new() { PlaceholderText = "Filter by title or app", MaxLength = 200 };
        private readonly ListView choices = new() { Height = 244, DisplayMemberPath = nameof(Target.Display) };
        private readonly TextBlock pickerHint = Hint("");
        private readonly ListView saved = new() { Height = 308, DisplayMemberPath = nameof(Receipt.Display) };
        private readonly TextBlock receiptInfo = Hint("Saves appear here only during this session.");
        private readonly TextBlock receiptPath = Hint("");
        private readonly Grid buffer = new() { ColumnSpacing = 14 };
        private readonly StackPanel picker = new() { Visibility = Visibility.Collapsed };
        private readonly ContentControl options = new() { HorizontalContentAlignment = HorizontalAlignment.Stretch };
        private Target[] candidates = [];
        private string? folder;
        private string defaultFolder = "";
        private Snapshot? state;
        private bool busy, checking, closed, ready;
        private string rememberedSettings = "";
        private int page;
        private ulong serial;

        private static TextBlock Hint(string text)
        {
            var label = Caption(text);
            label.TextWrapping = TextWrapping.Wrap;
            return label;
        }

        private static ComboBox Choice(string title, params string[] labels) =>
            new() { Header = title, ItemsSource = labels, SelectedIndex = 0 };

        private static StackPanel Stack(params UIElement[] children)
        {
            var group = new StackPanel { Spacing = 10 };
            foreach (var child in children) group.Children.Add(child);
            return group;
        }

        private static StackPanel Bar(params UIElement[] children)
        {
            var row = Stack(children);
            row.Orientation = Orientation.Horizontal;
            row.Spacing = 8;
            return row;
        }

        private static Border Screen(Image picture, TextBlock message, int height, string description)
        {
            AutomationProperties.SetName(picture, description);
            var screen = new Grid { Height = height };
            screen.Children.Add(picture);
            message.HorizontalAlignment = HorizontalAlignment.Center;
            message.VerticalAlignment = VerticalAlignment.Center;
            message.TextAlignment = TextAlignment.Center;
            message.Margin = new(24);
            message.Foreground = new SolidColorBrush(Microsoft.UI.Colors.White);
            screen.Children.Add(message);
            return new Border { Child = screen, CornerRadius = new(8), Background = new SolidColorBrush(Microsoft.UI.Colors.Black) };
        }

        private static async Task<BitmapImage> PictureAsync(string base64)
        {
            using var stream = new InMemoryRandomAccessStream();
            using var writer = new DataWriter(stream);
            writer.WriteBytes(Convert.FromBase64String(base64));
            await writer.StoreAsync();
            writer.DetachStream();
            stream.Seek(0);
            var bitmap = new BitmapImage();
            await bitmap.SetSourceAsync(stream);
            return bitmap;
        }

        private Button Command(string title, Func<Task> action, bool primary = false) =>
            owner.ActionButton(title, () => RunAsync(action), primary);

        private async Task RunAsync(Func<Task> action)
        {
            if (busy || closed) return;
            busy = true;
            try { await action(); }
            finally { busy = false; }
        }

        private T Visible<T>(T element, Func<Snapshot, bool> condition) where T : FrameworkElement
        {
            element.Visibility = Visibility.Collapsed;
            bindings.Add(s => element.Visibility = ShowIf(condition(s)));
            return element;
        }

        private FrameworkElement Toolbar()
        {
            var timer = Caption("");
            timer.VerticalAlignment = VerticalAlignment.Center;
            bindings.Add(s =>
            {
                string rec = s.Recording ? $"● REC {TimeSpan.FromSeconds(s.Live?.Elapsed ?? 0):hh\\:mm\\:ss}" : "";
                timer.Text = s.Saving is double fraction ? $"{rec}  Saving {fraction:P0}" : rec;
            });
            return Bar(timer,
                Visible(Command("Cancel save", () => SendAsync(new { op = "cancel" })), s => s.Saving != null),
                Visible(Command("Stop", StopAsync), s => s.Recording),
                Visible(Command("Save clip", QuickAsync, true), s => s.Recording && s.Saving == null && s.Live?.Seconds > 0),
                Visible(Command("Open AVI", PickVideoAsync), s => !s.Recording));
        }

        public void Build()
        {
            owner.AddPage("Replay buffer", "\uE7C8", BuildBuffer(), () => ShowAsync(0), Toolbar());
            owner.AddPage("Clip editor", "\uE78C", BuildEditor(), () => ShowAsync(1), Toolbar());
            owner.AddPage("Saved clips", "\uE8B7", BuildSaved(), () => ShowAsync(2), Toolbar());
            owner.AddAccelerator(VirtualKey.O, VirtualKeyModifiers.Control, async () =>
                await owner.GuardAsync(() => RunAsync(PickVideoAsync)));
            owner.AddAccelerator(VirtualKey.S, VirtualKeyModifiers.Control, async () =>
            {
                if (state?.Recording == true) await owner.GuardAsync(() => RunAsync(QuickAsync));
                else if (page == 1) await owner.GuardAsync(() => RunAsync(ExportAsync));
            });
            owner.AddAccelerator(VirtualKey.Escape, VirtualKeyModifiers.None, async () =>
            {
                if (state?.Recording == true) await owner.GuardAsync(() => RunAsync(StopAsync));
                else if (page == 0 && picker.Visibility == Visibility.Visible)
                    await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(false)));
            });
            owner.AddAccelerator(VirtualKey.F, VirtualKeyModifiers.Control, () =>
            {
                if (page == 0 && picker.Visibility == Visibility.Visible) search.Focus(FocusState.Keyboard);
            });
            polling.Tick += async (_, _) =>
            {
                if (checking || busy || closed) return;
                checking = true;
                try { await owner.GuardAsync(() => SendAsync(new { op = "status", picture = page == 0, serial })); }
                finally { checking = false; }
            };
            owner.Root.AllowDrop = true;
            owner.Root.DragOver += (_, args) =>
            {
                if (!busy && state?.Recording == false && args.DataView.Contains(StandardDataFormats.StorageItems))
                    args.AcceptedOperation = DataPackageOperation.Copy;
            };
            owner.Root.Drop += async (_, args) =>
            {
                if (!args.DataView.Contains(StandardDataFormats.StorageItems)) return;
                var deferral = args.GetDeferral();
                try
                {
                    await owner.GuardAsync(() => RunAsync(async () =>
                    {
                        var items = await args.DataView.GetStorageItemsAsync();
                        await OpenAsync(items.Select(item => item.Path).ToArray());
                    }));
                }
                finally { deferral.Complete(); }
            };
        }

        private FrameworkElement BuildBuffer()
        {
            target.TextWrapping = TextWrapping.Wrap;
            target.MaxLines = 2;
            AutomationProperties.SetName(capacity, "History memory used");
            AutomationProperties.SetName(fullness, "Rolling history duration filled");
            var select = Visible(Command("Choose window", LoadWindowsAsync), s => !s.Recording);
            var forget = Visible(Command("Forget", () => SendAsync(new { op = "forget" })), s => !s.Recording && s.Selected != null);
            var start = Visible(Command("Start capture", StartAsync, true), s => s.Selected != null && !s.Recording && !s.Take);
            var stopped = Visible(Card(Stack(Heading("Stopped take"), takeInfo,
                Bar(Command("Review", ReviewAsync, true), Command("Discard buffer", DiscardAsync)))), s => s.Take);
            var source = Card(Stack(target, targetInfo, Bar(select, forget), start,
                Visible(Command("Stop and discard…", DiscardAsync), s => s.Recording && s.Saving == null),
                Hint("Only this window is recorded, including content you open inside it. No desktop, microphone or audio. Stop before handling private information.")));
            var screen = Screen(liveImage, monitor, 240, "Live selected-window preview");
            screen.Tapped += async (_, _) =>
            {
                if (state?.Recording != false) return;
                await owner.GuardAsync(() => RunAsync(state.Take ? ReviewAsync : LoadWindowsAsync));
            };
            var preview = Card(Stack(screen, telemetry, fullness, meter, capacity,
                Hint("Ctrl+Alt+S saves a silent copy while rolling. Esc stops and keeps the take in memory.")));
            var left = Stack(source, stopped, preview);
            rate.SelectedIndex = size.SelectedIndex = 1;
            quality.ValueChanged += (_, _) => quality.Header = $"JPEG quality · {quality.Value:0}";
            folderText.IsTextSelectionEnabled = true;
            options.Content = Stack(Heading("Capture settings"), Bar(duration, rate), size, quality, cursor,
                Heading("Quick saves"), folderText,
                Bar(Command("Save folder", async () =>
                {
                    if (await owner.OpenFolderAsync() is string path)
                    {
                        await owner.CallAsync(new { op = "check_folder", folder = path });
                        folder = path;
                        folderText.Text = path;
                    }
                }), Command("Default", () =>
                {
                    folder = null;
                    folderText.Text = defaultFolder;
                    return Task.CompletedTask;
                })), Hint("New AVI files only. A synced folder can share your video."),
                Command("Remember settings", async () =>
                {
                    await SaveSettingsAsync();
                    owner.Notify("Settings saved. The selected window is never stored.", InfoBarSeverity.Success);
                }), Hint("Capture settings are remembered on start and when closing. The window is never saved."));
            var right = Card(options);
            buffer.ColumnDefinitions.Add(new ColumnDefinition());
            buffer.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(296) });
            Grid.SetColumn(right, 1);
            buffer.Children.Add(left);
            buffer.Children.Add(right);
            AutomationProperties.SetName(search, "Filter windows by title or application");
            AutomationProperties.SetName(choices, "Restored application windows");
            search.TextChanged += (_, _) => Filter();
            choices.SelectionChanged += (_, _) =>
            {
                if (choices.SelectedItem is Target choice) pickerHint.Text = choice.Display;
            };
            choices.DoubleTapped += async (_, _) => await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(true)));
            search.KeyDown += async (_, args) =>
            {
                if (args.Key != VirtualKey.Enter || choices.Items.Count != 1) return;
                args.Handled = true;
                choices.SelectedIndex = 0;
                await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(true)));
            };
            picker.Children.Add(Card(Stack(Heading("Choose a window"),
                Hint("Choosing a window does not start capture. Restore minimized windows and refresh if needed."),
                search, choices, pickerHint, Bar(Command("Use selected window", () => EndPickerAsync(true), true),
                    Command("Refresh", LoadWindowsAsync), Command("Cancel", () => EndPickerAsync(false))))));
            return new ScrollViewer { Content = Stack(picker, buffer) };
        }

        private async Task LoadWindowsAsync()
        {
            buffer.Visibility = Visibility.Collapsed;
            picker.Visibility = Visibility.Visible;
            candidates = [];
            choices.ItemsSource = candidates;
            pickerHint.Text = "Finding visible windows…";
            try
            {
                candidates = (await owner.CallAsync(new { op = "windows", host = Environment.ProcessId }))
                    .Deserialize<Target[]>(Json) ?? [];
                Filter();
                search.Focus(FocusState.Programmatic);
            }
            catch
            {
                pickerHint.Text = "Could not list windows. Refresh or cancel.";
                throw;
            }
        }

        private void Filter()
        {
            string filter = search.Text.Trim();
            var rows = candidates.Where(c => c.Display.Contains(filter, StringComparison.OrdinalIgnoreCase)).ToArray();
            choices.ItemsSource = rows;
            pickerHint.Text = rows.Length == 0 ? "No matches. Restore the window, clear the filter and refresh." : $"{rows.Length} available  ·  Select one window.";
        }

        private async Task EndPickerAsync(bool select)
        {
            if (select)
            {
                if (choices.SelectedItem is not Target selected) throw new InvalidOperationException("Select a window first.");
                await SendAsync(new { op = "choose", id = selected.Id });
            }
            else await SendAsync(new { op = "dismiss" });
            candidates = [];
            search.Text = "";
            choices.ItemsSource = null;
            pickerHint.Text = "";
            picker.Visibility = Visibility.Collapsed;
            buffer.Visibility = Visibility.Visible;
        }

        private object Settings() => new
        {
            seconds = duration.SelectedIndex == 1 ? 60 : 30,
            fps = rate.SelectedIndex switch { 0 => 15, 2 => 30, _ => 24 },
            size = size.SelectedIndex switch { 0 => "Small", 2 => "Full", _ => "Hd" },
            quality = (int)quality.Value, cursor = cursor.IsChecked == true, folder
        };

        private async Task LoadSettingsAsync()
        {
            var response = await owner.CallAsync(new { op = "preferences" });
            var prefs = response.GetProperty("settings");
            duration.SelectedIndex = prefs.GetProperty("seconds").GetInt32() == 60 ? 1 : 0;
            rate.SelectedIndex = prefs.GetProperty("fps").GetInt32() switch { 15 => 0, 30 => 2, _ => 1 };
            size.SelectedIndex = prefs.GetProperty("size").GetString() switch { "Small" => 0, "Full" => 2, _ => 1 };
            quality.Value = prefs.GetProperty("quality").GetDouble();
            cursor.IsChecked = prefs.GetProperty("cursor").GetBoolean();
            defaultFolder = response.GetProperty("defaultFolder").GetString() ?? "";
            folder = prefs.GetProperty("folder").GetString();
            folderText.Text = folder ?? defaultFolder;
            if (response.GetProperty("warning").GetString() is string warning) owner.Notify(warning, InfoBarSeverity.Warning);
            ready = true;
            rememberedSettings = JsonSerializer.Serialize(Settings());
        }

        private async Task SaveSettingsAsync()
        {
            var settings = Settings();
            await SendAsync(new { op = "configure", settings });
            rememberedSettings = JsonSerializer.Serialize(settings);
        }

        private async Task ShowAsync(int index)
        {
            page = index;
            if (page != 1) Pause();
            if (!ready) await LoadSettingsAsync();
            if (state == null) await SendAsync(new { op = "status" });
            if (page == 1) await DrawAsync();
            if (page == 2) await RefreshSavedAsync();
        }

        private bool LosingSelection => state is { Reviewing: false, Editor.Modified: true };

        private async Task<bool> ReplaceSelectionAsync() => !LosingSelection ||
            await owner.ConfirmAsync("Replace the current selection?", "The current AVI has unexported marks. Its original file will not be changed.", "Replace marks");

        private async Task StartAsync()
        {
            if (!ready || state?.Selected is not Target chosen || state.Recording || state.Take)
                throw new InvalidOperationException("Choose one window and clear any retained take before recording.");
            if (!await ReplaceSelectionAsync()) return;
            var settings = Settings();
            if (!await owner.ConfirmAsync("Record this window?",
                $"{chosen.Title}\n{chosen.App} · PID {chosen.Pid}\n\n" +
                $"{duration.SelectedItem} rolling history · {size.SelectedItem} · {rate.SelectedItem} · {(cursor.IsChecked == true ? "cursor on" : "cursor off")}\n" +
                $"Quick saves: {folder ?? defaultFolder}\n\n" +
                "Anything opened inside this window may be recorded. No desktop or audio. Only record content you have permission to capture. Use Stop or Esc to end the session.", "Start recording")) return;
            Pause();
            await SendAsync(new { op = "start", settings, id = chosen.Id, confirmed = true, replace = true });
            rememberedSettings = JsonSerializer.Serialize(settings);
        }
        private Task QuickAsync() => SendAsync(new { op = "quick" });
        private Task StopAsync() => SendAsync(new { op = "stop" });
        private async Task ReviewAsync()
        {
            if (!await ReplaceSelectionAsync()) return;
            Pause();
            await SendAsync(new { op = "review", replace = true }, true);
        }

        private async Task DiscardAsync()
        {
            if (state?.Saving != null) throw new InvalidOperationException("Wait for the save to finish.");
            if (!await owner.ConfirmAsync(state?.Recording == true ? "Stop and discard the buffer?" : "Discard the stopped take?",
                "The in-memory video and its trim marks will be lost. Already saved clips are not affected.", "Discard")) return;
            await SendAsync(new { op = "discard", confirmed = true });
            if (state?.Editor == null) owner.GoTo(0);
        }

        private async Task PickVideoAsync()
        {
            if (state?.Recording == true) throw new InvalidOperationException("Stop capture before opening a clip.");
            if (await owner.OpenFileAsync(".avi") is string path) await OpenAsync([path]);
        }

        public Task ReceiveAsync(string[] paths)
        {
            if (busy || closed) throw new InvalidOperationException("Finish the current Replay action before opening an input.");
            return RunAsync(() => OpenAsync(paths));
        }

        private async Task OpenAsync(string[] paths)
        {
            if (state?.Recording == true) throw new InvalidOperationException("Stop capture before opening a clip.");
            var input = await owner.CallAsync(new { op = "review_input", paths });
            if (!await ReplaceSelectionAsync()) return;
            Pause();
            await SendAsync(new { op = "open", path = input.GetProperty("path").GetString(), replace = true }, true);
        }

        private async Task SendAsync(object request, bool edit = false)
        {
            var reply = (await owner.CallAsync(request)).Deserialize<Snapshot>(Json)
                ?? throw new InvalidOperationException("Missing replay status.");
            if (closed) return;
            var previous = state;
            state = reply;
            foreach (var bind in bindings) bind(reply);
            options.IsEnabled = !reply.Recording;
            target.Text = reply.Selected?.Title ?? "Choose one application window";
            targetInfo.Text = reply.Selected is Target selected
                ? $"{selected.App}   ·   PID {selected.Pid}   ·   {(reply.Recording ? "Recording" : "Not recording")}"
                : "No window selected. Choosing a target does not start capture.";
            takeInfo.Text = $"{reply.TakeSeconds:0.00} s · " + (reply.Unsaved ? "Only in memory. Export the full take to keep it before discarding." : "Full take saved. Discard the in-memory copy to capture again.") +
                (reply.MarkedTake ? "\nYour stopped take’s trim marks are retained." : "");
            owner.Title = reply.Recording ? "● Recording  ·  Rusty Replay Preview" : "Rusty Replay Preview";
            if (reply.Recording || reply.Saving != null) polling.Start(); else polling.Stop();
            RenderMonitor(reply);
            SyncEditor(reply);
            if (edit || (previous?.Recording == true && !reply.Recording && reply.Take)) owner.GoTo(1);
            if (!string.IsNullOrEmpty(reply.Problem)) owner.Notify(reply.Problem, InfoBarSeverity.Error);
            else if (reply.Recent != null && reply.Revision != previous?.Revision)
                owner.Notify($"Saved {reply.Recent.Seconds:0.00} s  ·  {reply.Recent.Path}", InfoBarSeverity.Success);
            if (reply.Revision != previous?.Revision && page == 2) await RefreshSavedAsync();
            if (reply.Live?.Picture is string picture && page == 0)
            {
                var bitmap = await PictureAsync(picture);
                if (state == reply && !closed)
                {
                    liveImage.Source = bitmap;
                    serial = reply.Live.Serial;
                    monitor.Visibility = Visibility.Collapsed;
                }
            }
        }

        private void RenderMonitor(Snapshot reply)
        {
            if (reply.Live is not Live live)
            {
                serial = 0;
                liveImage.Source = null;
                monitor.Visibility = Visibility.Visible;
                monitor.Text = reply.Recording ? "Starting Windows Graphics Capture…" :
                    reply.Take ? "Stopped  ·  Review the retained take in Clip editor." : "Start capture to preview the chosen window here.";
                capacity.Value = 0;
                fullness.Value = 0;
                meter.Text = "256 MiB rolling history limit  ·  Video only";
                telemetry.Text = "Silent Motion JPEG  ·  SDR  ·  Windows Graphics Capture";
                return;
            }
            if (live.Serial == 0) monitor.Text = "Waiting for the first picture…";
            var seconds = duration.SelectedIndex == 1 ? 60 : 30;
            fullness.Value = Math.Min(1, live.Seconds / seconds);
            capacity.Value = (double)live.Bytes / live.Limit;
            meter.Text = $"{live.Seconds:0.0} / {seconds} s buffered   ·   {live.Bytes / 1048576d:0.0} / 256 MiB" +
                (live.Short ? "   ·   Memory limit shortened the take. Reduce size, JPEG quality or frame rate." : "");
            telemetry.Text = $"{live.Size[0]} × {live.Size[1]}   ·   {live.Fps:0.0} new fps" +
                (live.Idle > 3 ? $"   ·   No new picture for {live.Idle} s" : "") +
                (live.Shortcut ? "\nCtrl+Alt+S saves while you work." : "\nGlobal shortcut unavailable. Use Save clip or Ctrl+S.");
        }

        private FrameworkElement BuildSaved()
        {
            AutomationProperties.SetName(saved, "Clips saved this session");
            receiptPath.IsTextSelectionEnabled = true;
            saved.SelectionChanged += (_, _) => receiptPath.Text = (saved.SelectedItem as Receipt)?.Path ?? "Select a clip.";
            saved.DoubleTapped += async (_, _) => await owner.GuardAsync(() => RunAsync(OpenSelectedAsync));
            return new ScrollViewer
            {
                Content = Card(Stack(Heading("This session"), receiptInfo, saved, receiptPath,
                    Bar(Command("Review clip", OpenSelectedAsync, true), Command("Show in Explorer", ShowSelectedAsync),
                        Command("Quick-save folder", ShowFolderAsync)),
                    Hint("No folder scan. Open AVI or drop one indexed Replay video to review an earlier save.")))
            };
        }

        private Receipt SelectedReceipt() => saved.SelectedItem as Receipt ?? throw new InvalidOperationException("Select a saved clip first.");

        private Task OpenSelectedAsync() => OpenAsync([SelectedReceipt().Path]);

        private async Task ShowFolderAsync()
        {
            var path = folder ?? defaultFolder;
            await owner.CallAsync(new { op = "check_folder", folder = path });
            var destination = await StorageFolder.GetFolderFromPathAsync(path);
            if (!await Launcher.LaunchFolderAsync(destination)) owner.Notify("Could not open the folder.", InfoBarSeverity.Warning);
        }

        private async Task ShowSelectedAsync()
        {
            string path = SelectedReceipt().Path;
            await owner.CallAsync(new { op = "locate", path });
            var file = await StorageFile.GetFileFromPathAsync(path);
            var parent = await file.GetParentAsync() ?? throw new InvalidOperationException("Cannot locate this file's folder.");
            var launch = new FolderLauncherOptions();
            launch.ItemsToSelect.Add(file);
            if (!await Launcher.LaunchFolderAsync(parent, launch)) owner.Notify("Could not open the folder.", InfoBarSeverity.Warning);
        }

        private async Task RefreshSavedAsync()
        {
            var items = (await owner.CallAsync(new { op = "saved" })).Deserialize<Receipt[]>(Json) ?? [];
            var selectedPath = (saved.SelectedItem as Receipt)?.Path;
            saved.ItemsSource = items;
            saved.SelectedItem = items.FirstOrDefault(row => row.Path == selectedPath) ?? items.FirstOrDefault();
            receiptInfo.Text = items.Length > 0 ? $"{items.Length} recent saves  ·  Up to 64 kept in this list."
                : "Nothing saved yet. Use Save clip during capture or export a range in Clip editor.";
        }

        public async Task<bool> CanCloseAsync()
        {
            if (busy) { owner.Notify("Finish the current operation before closing."); return false; }
            Pause();
            if (state?.Recording == true) await RunAsync(StopAsync);
            if (state?.Saving != null)
            {
                owner.Notify("Wait for the save to finish or cancel it before closing.");
                return false;
            }
            if (ready && rememberedSettings != JsonSerializer.Serialize(Settings()))
            {
                try { await RunAsync(SaveSettingsAsync); }
                catch (Exception error)
                {
                    owner.Notify($"Settings were not saved. Choose an existing local folder or Default, then try again. {error.Message}", InfoBarSeverity.Error);
                    return false;
                }
            }
            bool unsaved = state?.Unsaved == true;
            if (!unsaved && state?.Editor?.Modified != true && state?.MarkedTake != true) return true;
            return await owner.ConfirmAsync(unsaved ? "Discard the stopped take?" : "Discard trim marks?",
                (unsaved ? "The full take has not been saved. " : "") +
                "Any unexported marks will be lost. Cancel to return to the editor.", "Discard and exit");
        }

        public void Close()
        {
            closed = true;
            polling.Stop();
            Pause();
            liveImage.Source = null;
            editImage.Source = null;
        }
    }
}
