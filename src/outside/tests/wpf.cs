// A small WPF app for the tests. It knows nothing of winstage, and it starts
// only on a winstage desktop. With the argument "soft" it renders in software,
// and with "busy" its first button takes eight seconds.
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows;
using System.Windows.Controls;
using System.Windows.Input;
using System.Windows.Interop;
using System.Windows.Media;
using System.Windows.Shapes;

static class Desktop
{
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint thread);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern bool GetUserObjectInformation(IntPtr handle, int index, StringBuilder info, int bytes, out int needed);

    public static bool IsHidden()
    {
        var name = new StringBuilder(256);
        int needed;
        return GetUserObjectInformation(GetThreadDesktop(GetCurrentThreadId()), 2, name, 512, out needed)
            && name.ToString().StartsWith("winstage-");
    }
}

static class Stage
{
    [STAThread]
    static int Main(string[] args)
    {
        // No window may ever open where a person could see it.
        if (!Desktop.IsHidden()) return 3;
        if (args.Length > 0 && args[0] == "soft") RenderOptions.ProcessRenderMode = RenderMode.SoftwareOnly;

        var window = new Window
        {
            Title = "Stage: READY",
            Width = 560,
            Height = 440,
            Left = 100,
            Top = 100,
            WindowStartupLocation = WindowStartupLocation.Manual,
            ShowActivated = false,
        };
        var status = new TextBlock { Name = "status", Text = "READY", Margin = new Thickness(0, 8, 0, 8) };
        var input = new TextBox { Name = "input", Width = 200, HorizontalAlignment = HorizontalAlignment.Left };
        // The next one for the Tab key.
        var last = new TextBox { Name = "last", Width = 200, HorizontalAlignment = HorizontalAlignment.Left };
        var box = new Rectangle { Width = 140, Height = 40, Fill = new SolidColorBrush(Color.FromRgb(200, 0, 0)), HorizontalAlignment = HorizontalAlignment.Left };
        Action<string> set = delegate(string text)
        {
            status.Text = text;
            window.Title = "Stage: " + text;
            box.Fill = new SolidColorBrush(Color.FromRgb(0, 160, 0));
        };
        var change = new Button { Name = "changeButton", Content = "Change label", Width = 140, HorizontalAlignment = HorizontalAlignment.Left };
        var busy = args.Length > 0 && args[0] == "busy";
        change.Click += delegate
        {
            if (busy) System.Threading.Thread.Sleep(8000);
            set("CHANGED " + input.Text);
        };
        var wrap = new CheckBox { Name = "wrap", Content = "Wrap lines", Margin = new Thickness(0, 8, 0, 8) };
        var list = new ListBox { Name = "list", Width = 160, HorizontalAlignment = HorizontalAlignment.Left };
        foreach (var entry in new[] { "Alpha", "Beta", "Gamma" }) list.Items.Add(entry);
        list.SelectionChanged += delegate { set("PICKED " + list.SelectedItem); };
        var size = new ComboBox { Name = "size", Width = 140, HorizontalAlignment = HorizontalAlignment.Left, Margin = new Thickness(0, 8, 0, 8) };
        foreach (var entry in new[] { "Small", "Medium", "Large" }) size.Items.Add(entry);
        size.SelectedIndex = 0;
        var ask = new Button { Name = "ask", Content = "Ask first", Width = 140, HorizontalAlignment = HorizontalAlignment.Left };
        ask.Click += delegate
        {
            var answer = MessageBox.Show(window, "Really?", "Confirm", MessageBoxButton.OKCancel);
            set(answer == MessageBoxResult.OK ? "CONFIRMED" : "CANCELLED");
        };
        var off = new Button { Name = "off", Content = "Not now", IsEnabled = false, Width = 140, HorizontalAlignment = HorizontalAlignment.Left };
        var menu = new Menu();
        var file = new MenuItem { Header = "File" };
        var mark = new MenuItem { Header = "Mark" };
        mark.Click += delegate { set("MARKED"); };
        file.Items.Add(mark);
        menu.Items.Add(file);

        var panel = new StackPanel { Margin = new Thickness(20) };
        foreach (var child in new UIElement[] { change, input, last, status, wrap, list, size, ask, off, box })
            panel.Children.Add(child);
        var all = new DockPanel();
        DockPanel.SetDock(menu, Dock.Top);
        all.Children.Add(menu);
        all.Children.Add(panel);
        window.Content = all;
        window.KeyDown += delegate(object sender, KeyEventArgs e)
        {
            if (e.Key == Key.S && Keyboard.Modifiers == ModifierKeys.Control) set("SAVED");
        };
        new Application().Run(window);
        return 0;
    }
}
