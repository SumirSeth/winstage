// A small WinForms form for the tests: each field has a label above it with
// the same name. It knows nothing of winstage, and it starts only on a
// winstage desktop.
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

class Invoice : Form
{
    readonly TextBox item = new TextBox();
    readonly TextBox quantity = new TextBox();
    readonly TextBox total = new TextBox();
    readonly Label status = new Label();

    void Field(string text, TextBox box, string name, int x)
    {
        Controls.Add(new Label { Text = text, Location = new Point(x, 14), Size = new Size(100, 18) });
        box.Name = name;
        box.AccessibleName = text;
        box.Location = new Point(x, 34);
        box.Size = new Size(120, 24);
        Controls.Add(box);
    }

    Invoice()
    {
        Text = "Invoice";
        StartPosition = FormStartPosition.Manual;
        Location = new Point(100, 100);
        ClientSize = new Size(460, 160);
        Field("Item", item, "item", 16);
        Field("Quantity", quantity, "quantity", 150);
        Field("Total", total, "total", 284);
        total.ReadOnly = true;
        var add = new Button { Name = "add", Text = "Add", Location = new Point(16, 74), Size = new Size(90, 28) };
        add.Click += delegate
        {
            status.Text = "Added " + quantity.Text + " x " + item.Text;
            total.Text = quantity.Text;
        };
        status.Name = "status";
        status.Text = "Ready";
        status.Location = new Point(16, 116);
        status.Size = new Size(420, 20);
        Controls.Add(add);
        Controls.Add(status);
    }

    [STAThread]
    static int Main()
    {
        // No window may ever open where a person could see it.
        if (!Desktop.IsHidden()) return 3;
        Application.EnableVisualStyles();
        Application.Run(new Invoice());
        return 0;
    }
}
