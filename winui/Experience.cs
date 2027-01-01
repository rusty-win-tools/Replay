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
        private readonly TextBlock target = Heading("Choose an application window");
        private readonly TextBlock targetInfo = Hint("Capture stays off until you confirm.");
        private readonly TextBlock monitor = Hint("Waiting for the first picture…");
        private readonly TextBlock historyValue = RustyUi.Cell("", numeric: true);
        private readonly TextBlock memoryValue = RustyUi.Cell("", numeric: true);
        private readonly TextBlock shortcutInfo = Hint("");
        private readonly TextBlock telemetry = Hint("");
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
        private readonly TextBox search = new() { PlaceholderText = "Filter by title, app or PID  ·  Ctrl+F", MaxLength = 200 };
        private readonly ListView choices = new();
        private readonly Grid pickerResults = new() { Visibility = Visibility.Collapsed };
        private readonly Border noWindows = RustyUi.Empty("\uE721", "No matching windows",
            "Restore the window if it’s minimized, clear the filter and refresh.");
        private readonly TextBlock pickerHint = Hint("");
        private readonly ListView saved = new();
        private readonly Grid savedResults = new() { Visibility = Visibility.Collapsed };
        private readonly Border noClips = RustyUi.Empty("\uE8B7", "No clips saved this session",
            "Save a clip while capturing or export a range in Clip editor. Open AVI or drop a Replay file to review an earlier save.");
        private readonly TextBlock receiptInfo = Hint("");
        private readonly TextBlock receiptPath = Hint("");
        private readonly Grid buffer = new();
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
            label.TextTrimming = TextTrimming.None;
            return label;
        }

        private static ComboBox Choice(string title, params string[] labels) =>
            new() { Header = title, ItemsSource = labels, SelectedIndex = 0, HorizontalAlignment = HorizontalAlignment.Stretch };

        private static StackPanel Stack(params UIElement[] children)
        {
            var group = new StackPanel { Spacing = 10 };
            foreach (var child in children) group.Children.Add(child);
            return group;
        }

        private static Grid WithCommands(FrameworkElement content, FrameworkElement commands)
        {
            var row = RustyUi.Cells((content, 1), (commands, 1));
            row.ColumnDefinitions[1].Width = GridLength.Auto;
            return row;
        }

        private static StackPanel Table<T>(ListView list, string label, Func<T?, Grid> columns, Func<T, string> description)
            where T : class
        {
            AutomationProperties.SetName(list, label);
            list.ItemContainerStyle = StyleFor("ResultItem");
            list.SelectionMode = ListViewSelectionMode.Single;
            list.MaxHeight = 388;
            list.ContainerContentChanging += (_, args) =>
            {
                if (args.InRecycleQueue || args.Item is not T item) return;
                args.ItemContainer.Content = columns(item);
                AutomationProperties.SetName(args.ItemContainer, description(item));
                args.Handled = true;
            };
            var header = RustyUi.Inset(columns(null));
            header.Padding = new Thickness(12, 6, 14, 6);
            var table = Stack(header, list);
            table.Spacing = 2;
            return table;
        }

        private static Border Screen(Image picture, TextBlock message, string description)
        {
            AutomationProperties.SetName(picture, description);
            picture.Stretch = Stretch.Uniform;
            message.HorizontalAlignment = HorizontalAlignment.Center;
            message.VerticalAlignment = VerticalAlignment.Center;
            message.TextAlignment = TextAlignment.Center;
            message.Margin = new(24);
            var screen = RustyUi.Inset(new Grid { Children = { picture, message } });
            screen.Padding = new Thickness(0);
            screen.Height = 240;
            screen.SizeChanged += (_, e) => screen.Height = Math.Clamp(e.NewSize.Width * 9 / 16, 186, 564);
            return screen;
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
            var timer = Visible(RustyUi.Cell("", numeric: true), s => s.Recording || s.Saving != null);
            bindings.Add(s =>
            {
                string rec = s.Recording ? $"● REC {TimeSpan.FromSeconds(s.Live?.Elapsed ?? 0):hh\\:mm\\:ss}" : "";
                timer.Text = s.Saving is double fraction ? $"{rec}  Saving {fraction:P0}".Trim() : rec;
            });
            return RustyUi.Toolbar(timer,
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
            var source = Card(Stack(target, targetInfo,
                RustyUi.Toolbar(
                    Visible(Command("Choose window", LoadWindowsAsync, true), s => !s.Recording && s.Selected == null),
                    Visible(Command("Start capture", StartAsync, true), s => !s.Recording && !s.Take && s.Selected != null),
                    Visible(Command("Change window", LoadWindowsAsync), s => !s.Recording && s.Selected != null),
                    Visible(Command("Forget", () => SendAsync(new { op = "forget" })), s => !s.Recording && s.Selected != null),
                    Visible(Command("Stop and discard…", DiscardAsync), s => s.Recording && s.Saving == null)),
                Hint("Only this window is recorded, including anything you open inside it. No desktop, microphone or audio. Stop before handling private information.")));
            var stopped = Visible(Card(Stack(Heading("Stopped take"), takeInfo, RustyUi.Toolbar(
                Command("Review", ReviewAsync, true), Visible(Command("Discard buffer", DiscardAsync), s => s.Saving == null)))), s => s.Take);
            var screen = Screen(liveImage, monitor, "Live selected-window preview");
            var preview = Visible(Card(Stack(screen, telemetry)), s => s.Recording);
            var history = Visible(Card(Stack(Heading("Rolling history"),
                RustyUi.Cells((Caption("Duration"), 1), (historyValue, 1.6)), fullness,
                RustyUi.Cells((Caption("Memory"), 1), (memoryValue, 1.6)), capacity,
                Visible(Hint("The memory limit shortened this take. Try a smaller size, lower JPEG quality or a slower frame rate."),
                    s => s.Live?.Short == true),
                shortcutInfo, Hint("Esc stops capture and keeps the take in memory."))), s => s.Recording);
            var guide = Visible(RustyUi.Empty("\uE7C8", "Rolling history",
                "Replay holds up to 256 MiB of silent Motion JPEG in memory. Use Save clip to write a copy while recording, or Esc to stop and trim the take."), s => !s.Recording);
            bindings.Add(s => ToolTipService.SetToolTip(guide, s.Take ? "Review the stopped take" : "Choose a window"));
            guide.Tapped += async (_, _) =>
            {
                if (state?.Recording != false) return;
                await owner.GuardAsync(() => RunAsync(state.Take ? ReviewAsync : LoadWindowsAsync));
            };

            rate.SelectedIndex = size.SelectedIndex = 1;
            quality.ValueChanged += (_, _) => quality.Header = $"JPEG quality · {quality.Value:0}";
            cursor.VerticalAlignment = VerticalAlignment.Bottom;
            cursor.MinWidth = 0;
            options.Content = Card(Stack(Heading("Capture settings"),
                RustyUi.Pair(duration, rate, 244), RustyUi.Pair(size, cursor, 260), quality,
                Command("Remember settings", async () =>
                {
                    await SaveSettingsAsync();
                    owner.Notify("Settings saved. The selected window is never stored.", InfoBarSeverity.Success);
                }), Hint("Settings are also saved on start and when closing. The selected window is never stored.")));
            folderText.IsTextSelectionEnabled = true;
            var folderCommands = new ContentControl
            {
                HorizontalContentAlignment = HorizontalAlignment.Stretch,
                Content = RustyUi.Toolbar(Command("Save folder", async () =>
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
                }))
            };
            bindings.Add(s => folderCommands.IsEnabled = !s.Recording);
            var destination = Card(Stack(Heading("Quick saves"), RustyUi.Inset(folderText), folderCommands,
                Hint("New AVI files only. A synced folder can share your video.")));
            buffer.Children.Add(RustyUi.Pair(Stack(source, stopped, preview, destination), Stack(history, guide, options), 712, 1.48));
            BuildPicker();
            var body = new ScrollViewer { Content = new Grid { Children = { picker, buffer } } };
            body.SizeChanged += (_, e) => choices.MaxHeight = Math.Clamp(e.NewSize.Height - 238, 136, 760);
            picker.RegisterPropertyChangedCallback(UIElement.VisibilityProperty, (_, _) => body.ChangeView(null, 0, null, true));
            return body;
        }

        private static Grid WindowColumns(Target? row)
        {
            bool header = row == null;
            var name = RustyUi.Cell(row?.Title ?? "Window title", muted: header);
            name.TextWrapping = TextWrapping.Wrap;
            name.MaxLines = 2;
            return RustyUi.Cells((RustyUi.Cell(row?.App ?? "Application", muted: header), 1.15),
                (name, 2.5), (RustyUi.Cell(row?.Pid.ToString() ?? "PID", true, header), .55));
        }

        private void BuildPicker()
        {
            AutomationProperties.SetName(search, "Filter windows by title, application or process ID");
            pickerHint.MaxLines = 2;
            pickerHint.TextTrimming = TextTrimming.CharacterEllipsis;
            var use = new ContentControl { IsEnabled = false, Content = Command("Use selected window", () => EndPickerAsync(true), true) };
            pickerResults.Children.Add(Table<Target>(choices, "Restored application windows", WindowColumns, row => row.Display));
            search.TextChanged += (_, _) => Filter();
            choices.SelectionChanged += (_, _) =>
            {
                use.IsEnabled = choices.SelectedItem != null;
                pickerHint.Text = choices.SelectedItem is Target choice ? choice.Display : $"{choices.Items.Count} available  ·  Select one window.";
            };
            choices.DoubleTapped += async (_, _) => await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(true)));
            choices.KeyDown += async (_, args) =>
            {
                if (args.Key != VirtualKey.Enter || choices.SelectedItem == null) return;
                args.Handled = true;
                await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(true)));
            };
            search.KeyDown += async (_, args) =>
            {
                if (args.Key != VirtualKey.Enter || choices.Items.Count != 1) return;
                args.Handled = true;
                choices.SelectedIndex = 0;
                await owner.GuardAsync(() => RunAsync(() => EndPickerAsync(true)));
            };
            picker.Spacing = 10;
            picker.Children.Add(Card(Stack(Heading("Choose a window"),
                Hint("Selecting a window does not start capture. Restore minimized windows and refresh if needed."),
                WithCommands(search, RustyUi.Toolbar(Command("Refresh", LoadWindowsAsync), Command("Cancel", () => EndPickerAsync(false)))),
                WithCommands(pickerHint, use), pickerResults)));
            picker.Children.Add(noWindows);
        }

        private async Task LoadWindowsAsync()
        {
            buffer.Visibility = Visibility.Collapsed;
            picker.Visibility = Visibility.Visible;
            candidates = [];
            choices.ItemsSource = candidates;
            noWindows.Visibility = pickerResults.Visibility = Visibility.Collapsed;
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
            noWindows.Visibility = ShowIf(rows.Length == 0);
            pickerResults.Visibility = ShowIf(rows.Length != 0);
            pickerHint.Text = rows.Length == 0 ? "0 available" : $"{rows.Length} available  ·  Select one window.";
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
            target.Text = reply.Selected?.Title ?? "Choose an application window";
            if (reply.Selected != previous?.Selected) ToolTipService.SetToolTip(target, reply.Selected?.Title);
            targetInfo.Text = reply.Selected is Target selected
                ? $"{selected.App}   ·   PID {selected.Pid}   ·   {(reply.Recording ? "Recording" : "Not recording")}"
                : "Capture stays off until you confirm. Window selection is not saved.";
            takeInfo.Text = $"{reply.TakeSeconds:0.00} s · " + (reply.Unsaved ? "Only in memory. Export the full take to keep it before discarding." : "Full take saved. Discard the in-memory copy to capture again.") +
                (reply.MarkedTake ? "\nYour stopped take’s trim marks are retained." : "");
            owner.Title = reply.Recording ? "● Recording  ·  Rusty Replay" : "Rusty Replay";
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
                monitor.Text = "Starting Windows Graphics Capture…";
                capacity.Value = 0;
                fullness.Value = 0;
                historyValue.Text = memoryValue.Text = "Waiting…";
                shortcutInfo.Text = "Preparing the buffer…";
                telemetry.Text = "Silent Motion JPEG  ·  SDR";
                return;
            }
            if (live.Serial == 0) monitor.Text = "Waiting for the first picture…";
            var seconds = duration.SelectedIndex == 1 ? 60 : 30;
            fullness.Value = Math.Min(1, live.Seconds / seconds);
            capacity.Value = (double)live.Bytes / live.Limit;
            historyValue.Text = $"{live.Seconds:0.0} / {seconds} s";
            memoryValue.Text = $"{live.Bytes / 1048576d:0.0} / {live.Limit / 1048576d:0} MiB";
            shortcutInfo.Text = live.Shortcut ? "Ctrl+Alt+S saves while you work." : "Global shortcut unavailable. Use Save clip or Ctrl+S.";
            telemetry.Text = $"{live.Size[0]} × {live.Size[1]}   ·   {live.Fps:0.0} new fps   ·   Silent Motion JPEG  ·  SDR" +
                (live.Idle > 3 ? $"\nNo new picture for {live.Idle} s." : "");
        }

        private static Grid ClipColumns(Receipt? row)
        {
            bool header = row == null;
            return RustyUi.Cells(
                (RustyUi.Cell(row == null ? "Clip" : Path.GetFileName(row.Path), muted: header), 2.6),
                (RustyUi.Cell(row?.Seconds.ToString("N2") ?? "Time (s)", true, header), .9),
                (RustyUi.Cell(row?.Frames.ToString("N0") ?? "Frames", true, header), .9),
                (RustyUi.Cell(row == null ? "Size (MiB)" : $"{row.Bytes / 1048576d:N2}", true, header), 1));
        }

        private FrameworkElement BuildSaved()
        {
            var clips = Table<Receipt>(saved, "Clips saved this session", ClipColumns, row => row.Display);
            var actions = RustyUi.Toolbar(Visible(Command("Review clip", OpenSelectedAsync, true), s => !s.Recording),
                Command("Show in Explorer", ShowSelectedAsync));
            receiptPath.IsTextSelectionEnabled = true;
            saved.SelectionChanged += (_, _) =>
            {
                receiptPath.Text = (saved.SelectedItem as Receipt)?.Path ?? "Select a clip.";
                actions.Visibility = ShowIf(saved.SelectedItem != null);
            };
            saved.DoubleTapped += async (_, _) => await owner.GuardAsync(() => RunAsync(OpenSelectedAsync));
            saved.KeyDown += async (_, args) =>
            {
                if (args.Key != VirtualKey.Enter || saved.SelectedItem == null) return;
                args.Handled = true;
                await owner.GuardAsync(() => RunAsync(OpenSelectedAsync));
            };
            var detail = RustyUi.Inset(Stack(new ScrollViewer { Content = receiptPath, MaxHeight = 86 }, actions,
                Visible(Hint("Stop capture to review a saved clip."), s => s.Recording)));
            savedResults.Children.Add(Card(Stack(clips, detail)));
            var title = Stack(Heading("This session"), receiptInfo);
            title.Spacing = 3;
            var body = new ScrollViewer
            {
                Content = Stack(WithCommands(title, Command("Quick-save folder", ShowFolderAsync)),
                    new Grid { Children = { noClips, savedResults } })
            };
            body.SizeChanged += (_, e) => saved.MaxHeight = Math.Clamp(e.NewSize.Height - 272, 160, 820);
            return body;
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
            savedResults.Visibility = ShowIf(items.Length > 0);
            noClips.Visibility = ShowIf(items.Length == 0);
            receiptInfo.Text = $"{items.Length} recent {(items.Length == 1 ? "save" : "saves")} · Up to 64 listed · No folder scan.";
            if (saved.SelectedItem != null) saved.ScrollIntoView(saved.SelectedItem);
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
