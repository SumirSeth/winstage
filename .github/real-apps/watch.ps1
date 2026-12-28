# Logs every change of the lock timeout, the always-on-top windows and the
# front window of the visible desktop, until the file OUT.stop exists.
# For GitHub's machines only.
param($Out)
Add-Type -TypeDefinition @'
using System; using System.Collections.Generic; using System.IO; using System.Runtime.InteropServices; using System.Text; using System.Threading;
public static class W {
  delegate bool P(IntPtr h, IntPtr l);
  [DllImport("user32.dll", EntryPoint="SystemParametersInfoW")] static extern bool Get(uint a, uint b, out uint v, uint f);
  [DllImport("user32.dll")] static extern bool EnumWindows(P p, IntPtr l);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll", EntryPoint="GetWindowLongW")] static extern int Style(IntPtr h, int i);
  [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder s, int n);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  static string Name(IntPtr h) { var s = new StringBuilder(100); GetClassName(h, s, 100); return "0x" + h.ToInt64().ToString("x") + " " + s; }
  public static void Run(string path, string stop) {
    string last = ""; long looks = 0;
    using (var w = new StreamWriter(path)) { w.AutoFlush = true;
      while (!File.Exists(stop)) {
        uint v; Get(0x2000, 0, out v, 0);
        var top = new List<string>();
        EnumWindows((h, l) => { if (IsWindowVisible(h) && (Style(h, -20) & 8) != 0) top.Add(Name(h)); return true; }, IntPtr.Zero);
        top.Sort();
        string now = "lock=" + v + " front=" + Name(GetForegroundWindow()) + " top=[" + string.Join(", ", top.ToArray()) + "]";
        if (now != last) { w.WriteLine(DateTime.Now.ToString("HH:mm:ss.fff") + " " + now); last = now; }
        looks++; Thread.Sleep(1);
      }
      w.WriteLine("looks: " + looks);
    }
  }
}
'@
[W]::Run($Out, "$Out.stop")
