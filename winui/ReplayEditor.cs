using System.Diagnostics;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace RustyPreview;

public sealed partial class MainWindow
{
    private sealed partial class ReplayView
    {
        private readonly DispatcherTimer playback = new() { Interval = TimeSpan.FromMilliseconds(20) };
        private readonly Stopwatch elapsed = new();
        private readonly TextBlock editTitle = Heading("Review a take or open a Replay AVI");
        private readonly TextBlock editHint = Hint("Open a saved Replay AVI or stop capture to begin.");
        private readonly TextBlock positionText = Hint("");
        private readonly TextBlock rangeText = Hint("");
        private readonly Image editImage = new();
        private readonly Slider scrub = new() { Minimum = 0, StepFrequency = 1, IsThumbToolTipEnabled = false,
            TickPlacement = TickPlacement.BottomRight, SnapsTo = SliderSnapsTo.StepValues };
        private readonly Grid band = new() { Height = 6 };
        private readonly CheckBox loop = new() { Content = "Loop" };
        private readonly Button play = new() { Content = "Play", MinWidth = 78 };
        private readonly TextBox exportName = new() { Header = "New AVI name", MaxLength = 140, Text = "Replay-cut", Width = 218 };
        private Movie? movie;
        private int position, from, drawn = -1;
        private bool drawing, updating;

        private FrameworkElement BuildEditor()
        {
            AutomationProperties.SetName(scrub, "Video playhead, in frames");
            editTitle.TextTrimming = TextTrimming.CharacterEllipsis;
            for (int n = 0; n < 3; n++) band.ColumnDefinitions.Add(new ColumnDefinition());
            var marker = new Border
            {
                CornerRadius = new(3),
                Background = (Brush)Application.Current.Resources["PreviewAccent"]
            };
            Grid.SetColumn(marker, 1);
            band.Children.Add(marker);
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
            var review = Visible(Command("Stopped take", ReviewAsync), s => s.Take && !s.Reviewing);
            var tools = Stack(band, scrub, positionText,
                Bar(play, Command("Previous", () => SeekAsync(position - 1)),
                    Command("Next", () => SeekAsync(position + 1)), loop),
                Bar(Command("Go to in", () => SeekAsync(movie?.First ?? 0)),
                    Command("Go to out", () => SeekAsync(movie?.Last ?? 0)),
                    Command("−1 second", () => SeekAsync(position - (movie?.Fps ?? 0))),
                    Command("+1 second", () => SeekAsync(position + (movie?.Fps ?? 0)))),
                Bar(Command("Mark in", () => MarkAsync("in")), Command("Mark out", () => MarkAsync("out")),
                    Command("Reset range", () => MarkAsync("reset"))), rangeText);
            var exportButton = Visible(Command("Export cut…", ExportAsync, true), s => s.Saving == null);
            exportButton.VerticalAlignment = VerticalAlignment.Bottom;
            var export = Bar(exportName, exportButton);
            var screen = Screen(editImage, editHint, 276, "Replay clip frame");
            screen.Tapped += async (_, _) => await owner.GuardAsync(() => RunAsync(ToggleAsync));
            var editor = Card(Stack(editTitle, Bar(review,
                    Visible(Command("Discard stopped take…", DiscardAsync), s => s.Take && s.Saving == null)),
                screen,
                Visible(tools, s => s.Editor != null && !s.Recording)));
            var output = Visible(Card(Stack(Heading("Export a copy"), export,
                Hint("Both marked frames are included. Choose a folder to save a new indexed AVI without recompressing. Existing files are never replaced."))),
                s => s.Editor != null && !s.Recording);
            var pageBody = new ScrollViewer { Content = Stack(editor, output) };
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
            if (active == null)
            {
                editTitle.Text = "Review and trim a clip";
                editHint.Visibility = Visibility.Visible;
                editHint.Text = reply.Recording ? "Stop capture to review this take." : "Open a Replay AVI or stop capture to begin.";
                return;
            }
            editTitle.Text = $"{active.Label}   ·   {active.Size[0]} × {active.Size[1]}   ·   {active.Fps} fps";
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
            rangeText.Text = $"Frames {active.First + 1}–{active.Last + 1}   ·   {count} selected   ·   {Clock(count, active.Fps)}" +
                $"\n{Clock(active.First, active.Fps)} → {Clock(active.Last + 1, active.Fps)} (end exclusive)   ·   {active.Bytes / 1048576d:N2} MiB" +
                (active.Modified ? "   ·   Unexported marks" : "") +
                (reply.Reviewing && reply.Unsaved ? "   ·   Full take not yet saved" : "") +
                (active.Bytes >= 2_147_483_648L ? "\nAVI limit reached. Shorten the selection to less than 2 GiB." : "");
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
            positionText.Text = $"Frame {position + 1} / {movie.Count}    ·    {Clock(position, movie.Fps)} / {Clock(movie.Count, movie.Fps)}";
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
            if (movie.Bytes >= 2_147_483_648L) throw new InvalidOperationException("Shorten the selection to less than 2 GiB.");
            Pause();
            var id = movie.Id;
            var name = exportName.Text.Trim();
            if (name.Length == 0) throw new InvalidOperationException("Enter a name for the new AVI.");
            if (await owner.OpenFolderAsync() is string path)
                await SendAsync(new { op = "export", id, folder = path, name });
        }
    }
}
