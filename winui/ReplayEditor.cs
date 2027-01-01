using System.Diagnostics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed partial class ReplayView
    {
        private const long AviLimit = 2_147_483_648L;
        private readonly DispatcherTimer playback = new() { Interval = TimeSpan.FromMilliseconds(20) };
        private readonly Stopwatch elapsed = new();
        private readonly TextBlock editTitle = Heading("");
        private readonly TextBlock editInfo = Hint("");
        private readonly TextBlock editHint = Hint("Loading frame…");
        private readonly TextBlock positionText = RustyUi.Cell("", numeric: true);
        private readonly TextBlock firstFrame = RustyUi.Cell("", numeric: true);
        private readonly TextBlock lastFrame = RustyUi.Cell("", numeric: true);
        private readonly TextBlock frameCount = RustyUi.Cell("", numeric: true);
        private readonly TextBlock selectedTime = RustyUi.Cell("", numeric: true);
        private readonly TextBlock selectedSize = RustyUi.Cell("", numeric: true);
        private readonly TextBlock rangeText = Hint("");
        private readonly Image editImage = new();
        private readonly Slider scrub = new() { Minimum = 0, StepFrequency = 1, IsThumbToolTipEnabled = false,
            TickPlacement = TickPlacement.BottomRight, SnapsTo = SliderSnapsTo.StepValues };
        private readonly Grid band = new() { Height = 6 };
        private readonly CheckBox loop = new() { Content = "Loop", MinWidth = 0 };
        private readonly Button play = new() { Content = "Play", MinWidth = 78 };
        private readonly TextBox exportName = new() { Header = "New AVI name", MaxLength = 140, Text = "Replay-cut" };
        private Movie? movie;
        private int position, from, drawn = -1;
        private bool drawing, updating;

        private Button Transport(string glyph, string title, Func<Task> action)
        {
            var button = IconButton(glyph, title);
            button.Click += async (_, _) => await owner.GuardAsync(() => RunAsync(action));
            return button;
        }

        private Grid Boundary(bool start, TextBlock frame)
        {
            var mark = Command(start ? "Mark in" : "Mark out", () => MarkAsync(start ? "in" : "out"));
            mark.MinWidth = 86;
            ToolTipService.SetToolTip(mark, start ? "Include from this frame (I)" : "Include through this frame (O)");
            var jump = start
                ? Transport("\uE892", "Go to in point (Home)", () => SeekAsync(movie?.First ?? 0))
                : Transport("\uE893", "Go to out point (End)", () => SeekAsync(movie?.Last ?? 0));
            frame.TextWrapping = TextWrapping.Wrap;
            return Row(mark, frame, jump);
        }

        private FrameworkElement BuildEditor()
        {
            AutomationProperties.SetName(scrub, "Video playhead, in frames");
            editTitle.TextTrimming = TextTrimming.CharacterEllipsis;
            positionText.TextWrapping = TextWrapping.Wrap;
            play.Style = StyleFor("AccentButtonStyle");
            ToolTipService.SetToolTip(play, "Play or pause (Space)");
            for (int n = 0; n < 3; n++) band.ColumnDefinitions.Add(new ColumnDefinition());
            var marker = new ProgressBar { Value = 1, Maximum = 1, VerticalAlignment = VerticalAlignment.Center };
            AutomationProperties.SetAccessibilityView(marker, Microsoft.UI.Xaml.Automation.Peers.AccessibilityView.Raw);
            Grid.SetColumn(marker, 1);
            band.Children.Add(marker);
            var track = RustyUi.Inset(band);
            track.Padding = new Thickness(0);
            track.Margin = new Thickness(10, 0, 10, 0);
            scrub.ValueChanged += async (_, _) =>
            {
                if (!updating) await owner.GuardAsync(() => SeekAsync((int)Math.Round(scrub.Value)));
            };
            play.Click += async (_, _) => await owner.GuardAsync(ToggleAsync);
            playback.Tick += async (_, _) =>
            {
                if (drawing || !elapsed.IsRunning || movie == null) return;
                await owner.GuardAsync(async () =>
                {
                    var clip = movie;
                    if (clip == null || closed || page != 1) { Pause(); return; }
                    long targetFrame = from + (long)(elapsed.Elapsed.TotalSeconds * clip.Fps);
                    if (targetFrame > clip.Last && loop.IsChecked != true)
                    {
                        Pause();
                        SetPosition(clip.Last);
                    }
                    else
                    {
                        int length = clip.Last - clip.First + 1;
                        SetPosition(clip.First + (int)((targetFrame - clip.First) % length));
                    }
                    await DrawAsync();
                });
            };
            var take = Visible(RustyUi.Toolbar(
                Visible(RustyUi.Badge("Full take not yet saved"), s => s.Unsaved),
                Visible(Command("Stopped take", ReviewAsync), s => !s.Reviewing),
                Visible(Command("Discard stopped take…", DiscardAsync), s => s.Saving == null)), s => s.Take);
            var screen = Screen(editImage, editHint, "Replay clip frame");
            screen.Tapped += async (_, _) => await owner.GuardAsync(() => RunAsync(ToggleAsync));
            var timeline = Stack(track, scrub, positionText);
            timeline.Spacing = 2;
            var transport = RustyUi.Toolbar(play,
                Transport("\uE76B", "Previous frame (←)", () => SeekAsync(position - 1)),
                Transport("\uE76C", "Next frame (→)", () => SeekAsync(position + 1)),
                Command("−1 second", () => SeekAsync(position - (movie?.Fps ?? 0))),
                Command("+1 second", () => SeekAsync(position + (movie?.Fps ?? 0))), loop);
            var editor = Card(Stack(editTitle, editInfo, screen, timeline, transport));
            editor.VerticalAlignment = VerticalAlignment.Top;

            var measures = Stack(
                RustyUi.Cells((Caption("Frames"), 1), (frameCount, 1.45)),
                RustyUi.Cells((Caption("Duration"), 1), (selectedTime, 1.45)),
                RustyUi.Cells((Caption("AVI size"), 1), (selectedSize, 1.45)));
            measures.Spacing = 5;
            var selection = Card(Stack(WithCommands(Heading("Trim range"), Command("Reset range", () => MarkAsync("reset"))),
                Boundary(true, firstFrame), Boundary(false, lastFrame), RustyUi.Inset(measures), rangeText,
                Visible(RustyUi.Badge("Unexported marks"), s => s.Editor?.Modified == true)));
            var progress = Visible(new ProgressBar { Maximum = 1 }, s => s.Saving != null);
            AutomationProperties.SetName(progress, "AVI save progress");
            bindings.Add(s => progress.Value = s.Saving ?? 0);
            var exportButton = Visible(Command("Export cut…", ExportAsync, true), s => s.Saving == null && s.Editor?.Bytes < AviLimit);
            ToolTipService.SetToolTip(exportButton, "Export the selected frames (Ctrl+E)");
            var output = Card(Stack(Heading("Export a copy"), exportName, exportButton, progress,
                Visible(Hint("AVI limit reached. Shorten the selection to less than 2 GiB."), s => s.Editor?.Bytes >= AviLimit),
                Hint("Choose a folder to write a new indexed AVI without recompressing. Existing files are never replaced.")));
            var workspace = Visible(RustyUi.Pair(editor, Stack(selection, output), 760, 1.78), s => s.Editor != null && !s.Recording);
            var empty = Visible(RustyUi.Empty("\uE78C", "Open a Replay AVI",
                "Drop an indexed Replay AVI here or use Open AVI (Ctrl+O). Stop a capture to review its last take."), s => !s.Recording && s.Editor == null);
            var rolling = Visible(RustyUi.Empty("\uE7C8", "Recording in progress",
                "Select Stop or press Esc to keep the current take in memory and review it here."), s => s.Recording);
            var pageBody = new ScrollViewer { Content = Stack(take, new Grid { Children = { workspace, empty, rolling } }) };
            void Shortcut(VirtualKey key, Func<Task> action, VirtualKeyModifiers modifiers = VirtualKeyModifiers.None)
            {
                var shortcut = new KeyboardAccelerator { Key = key, Modifiers = modifiers };
                shortcut.Invoked += async (_, e) =>
                {
                    if (page != 1 || movie == null || state?.Recording == true || busy || closed ||
                        FocusManager.GetFocusedElement(owner.Root.XamlRoot) is TextBox) return;
                    e.Handled = true;
                    await owner.GuardAsync(() => RunAsync(action));
                };
                pageBody.KeyboardAccelerators.Add(shortcut);
            }
            Shortcut(VirtualKey.Space, ToggleAsync);
            Shortcut(VirtualKey.Left, () => SeekAsync(position - 1));
            Shortcut(VirtualKey.Right, () => SeekAsync(position + 1));
            Shortcut(VirtualKey.Home, () => SeekAsync(movie?.First ?? 0));
            Shortcut(VirtualKey.End, () => SeekAsync(movie?.Last ?? 0));
            Shortcut(VirtualKey.I, () => MarkAsync("in"));
            Shortcut(VirtualKey.O, () => MarkAsync("out"));
            Shortcut(VirtualKey.E, ExportAsync, VirtualKeyModifiers.Control);
            return pageBody;
        }

        private void SyncEditor(Snapshot reply)
        {
            var active = reply.Recording ? null : reply.Editor;
            if (active?.Id != movie?.Id)
            {
                Pause();
                drawn = -1;
                editImage.Source = null;
                position = 0;
                if (active != null) exportName.Text = $"Replay-{DateTime.Now:yyyyMMdd-HHmmss}";
            }
            movie = active;
            if (active == null) return;
            editTitle.Text = active.Label;
            ToolTipService.SetToolTip(editTitle, active.Label);
            editInfo.Text = $"{active.Size[0]} × {active.Size[1]}   ·   {active.Fps} fps   ·   {active.Count:N0} frames";
            if (drawn < 0)
            {
                editHint.Text = "Loading frame…";
                editHint.Visibility = Visibility.Visible;
            }
            int count = active.Last - active.First + 1;
            scrub.TickFrequency = active.Fps;
            band.ColumnDefinitions[0].Width = new(active.First, GridUnitType.Star);
            band.ColumnDefinitions[1].Width = new(count, GridUnitType.Star);
            band.ColumnDefinitions[2].Width = new(active.Count - active.Last - 1, GridUnitType.Star);
            AutomationProperties.SetName(band, $"Selected frames {active.First + 1} through {active.Last + 1}");
            firstFrame.Text = $"Frame {active.First + 1:N0}\n{Clock(active.First, active.Fps)}";
            lastFrame.Text = $"Frame {active.Last + 1:N0}\n{Clock(active.Last, active.Fps)}";
            frameCount.Text = $"{count:N0}";
            selectedTime.Text = Clock(count, active.Fps);
            selectedSize.Text = $"{active.Bytes / 1048576d:N2} MiB";
            rangeText.Text = $"Both marks are included. The range ends at {Clock(active.Last + 1, active.Fps)} (exclusive).";
            SetPosition(position);
        }

        private static string Clock(int frame, int fps) =>
            TimeSpan.FromSeconds((double)frame / fps).ToString(@"m\:ss\.fff");

        private void SetPosition(int frame)
        {
            if (movie == null) return;
            position = Math.Clamp(frame, 0, movie.Count - 1);
            updating = true;
            scrub.Maximum = Math.Max(1, movie.Count - 1);
            scrub.IsEnabled = movie.Count > 1;
            scrub.Value = position;
            updating = false;
            positionText.Text = $"Frame {position + 1:N0} / {movie.Count:N0}    ·    {Clock(position, movie.Fps)} / {Clock(movie.Count, movie.Fps)}";
        }

        private void Pause()
        {
            playback.Stop();
            elapsed.Reset();
            play.Content = "Play";
        }

        private async Task ToggleAsync()
        {
            if (movie == null || elapsed.IsRunning) { Pause(); return; }
            if (position < movie.First || position >= movie.Last) SetPosition(movie.First);
            from = position;
            play.Content = "Pause";
            elapsed.Restart();
            playback.Start();
            await DrawAsync();
        }

        private async Task SeekAsync(int frame)
        {
            Pause();
            SetPosition(frame);
            await DrawAsync();
        }

        private async Task DrawAsync()
        {
            if (drawing) return;
            drawing = true;
            try
            {
                // Only one frame crosses the pipe at a time. A drag keeps its latest target.
                while (!closed && page == 1 && movie is Movie clip && drawn != position)
                {
                    int index = position;
                    var bytes = await owner.CallAsync(new { op = "frame", id = clip.Id, index });
                    var image = await PictureAsync(bytes.GetString() ?? throw new InvalidOperationException("Missing JPEG picture."));
                    if (movie?.Id != clip.Id || index != position || closed) continue;
                    editImage.Source = image;
                    drawn = index;
                    editHint.Visibility = Visibility.Collapsed;
                }
            }
            catch
            {
                Pause();
                editImage.Source = null;
                editHint.Text = "Cannot show this frame. Step to another frame or open another clip.";
                editHint.Visibility = Visibility.Visible;
                drawn = -1;
                throw;
            }
            finally { drawing = false; }
        }

        private async Task MarkAsync(string side)
        {
            if (movie == null) return;
            Pause();
            await SendAsync(new { op = "mark", id = movie.Id, side, index = position });
        }

        private async Task ExportAsync()
        {
            if (movie == null) throw new InvalidOperationException("Open an indexed Replay AVI or review a stopped take first.");
            if (state?.Saving != null) throw new InvalidOperationException("Wait for the current save.");
            if (movie.Bytes >= AviLimit) throw new InvalidOperationException("Shorten the selection to less than 2 GiB.");
            Pause();
            var id = movie.Id;
            var name = exportName.Text.Trim();
            if (name.Length == 0) throw new InvalidOperationException("Enter a name for the new AVI.");
            if (await owner.OpenFolderAsync() is string path)
                await SendAsync(new { op = "export", id, folder = path, name });
        }
    }
}
