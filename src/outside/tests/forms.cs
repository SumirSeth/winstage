// A small WinForms app for the tests. It knows nothing of winstage, and it
// starts only on a winstage desktop. With the argument "busy" its first button
// takes eight seconds.
using System;
using System.Drawing;
using System.Runtime.InteropServices;
using System.Text;
using System.Windows.Forms;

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

class Stage : Form
{
    readonly Label status = new Label();
    readonly TextBox input = new TextBox();
    readonly Panel box = new Panel();
    bool changed;

    void Set(string text)
    {
        changed = true;
        status.Text = text;
        Text = "Stage: " + text;
        box.Invalidate();
    }

    Stage(bool busy)
    {
        Text = "Stage: READY";
        StartPosition = FormStartPosition.Manual;
        Location = new Point(100, 100);
        ClientSize = new Size(540, 360);
        KeyPreview = true;

        var menu = new MenuStrip();
        var file = new ToolStripMenuItem("File");
        file.DropDownItems.Add("Mark", null, delegate { Set("MARKED"); });
        // Its menu stays open, so that it can be clicked again.
        var count = new ToolStripMenuItem("Count");
        var counted = 0;
        var keepOpen = false;
        count.MouseDown += delegate { keepOpen = true; };
        count.Click += delegate { counted++; Set("COUNTED " + counted); };
        file.DropDownItems.Add(count);
        file.DropDown.Closing += delegate(object sender, ToolStripDropDownClosingEventArgs e)
        {
            e.Cancel = keepOpen;
        };
        menu.Items.Add(file);
        MainMenuStrip = menu;

        var change = new Button { Name = "changeButton", Text = "Change label", Location = new Point(20, 40), Size = new Size(140, 30) };
        change.Click += delegate
        {
            if (busy) System.Threading.Thread.Sleep(8000);
            Set("CHANGED " + input.Text);
        };
        input.Name = "input";
        input.Location = new Point(180, 43);
        input.Size = new Size(160, 24);
        status.Name = "status";
        status.Text = "READY";
        status.Location = new Point(20, 90);
        status.Size = new Size(300, 24);
        var wrap = new CheckBox { Name = "wrap", Text = "Wrap lines", Location = new Point(20, 130), Size = new Size(140, 24) };
        var list = new ListBox { Name = "list", Location = new Point(180, 130), Size = new Size(160, 80) };
        list.Items.AddRange(new object[] { "Alpha", "Beta", "Gamma" });
        list.SelectedIndexChanged += delegate { Set("PICKED " + list.SelectedItem); };
        var size = new ComboBox { Name = "size", DropDownStyle = ComboBoxStyle.DropDownList, Location = new Point(360, 130), Size = new Size(140, 24) };
        size.Items.AddRange(new object[] { "Small", "Medium", "Large" });
        size.SelectedIndex = 0;
        var ask = new Button { Name = "ask", Text = "Ask first", Location = new Point(20, 170), Size = new Size(140, 30) };
        ask.Click += delegate
        {
            var answer = MessageBox.Show(this, "Really?", "Confirm", MessageBoxButtons.OKCancel);
            Set(answer == DialogResult.OK ? "CONFIRMED" : "CANCELLED");
        };
        var off = new Button { Name = "off", Text = "Not now", Enabled = false, Location = new Point(360, 170), Size = new Size(140, 30) };

        // Drawn by the app itself: red at the start, green once the label has changed.
        box.Location = new Point(20, 240);
        box.Size = new Size(140, 40);
        box.Paint += delegate(object sender, PaintEventArgs e)
        {
            using (var brush = new SolidBrush(changed ? Color.FromArgb(0, 160, 0) : Color.FromArgb(200, 0, 0)))
                e.Graphics.FillRectangle(brush, box.ClientRectangle);
        };
        KeyDown += delegate(object sender, KeyEventArgs e)
        {
            if (e.Control && e.KeyCode == Keys.S) Set("SAVED");
        };
        Controls.AddRange(new Control[] { change, input, status, wrap, list, size, ask, off, box, menu });
    }

    [STAThread]
    static int Main(string[] args)
    {
        // No window may ever open where a person could see it.
        if (!Desktop.IsHidden()) return 3;
        Application.EnableVisualStyles();
        Application.Run(new Stage(args.Length > 0));
        return 0;
    }
}
