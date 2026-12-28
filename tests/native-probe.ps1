Add-Type -AssemblyName System.Drawing
if (!('NativeProbe' -as [type])) {
    Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Drawing;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading.Tasks;
public static class NativeProbe {
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string name);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h, out Rectangle area);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr h, ref Point point);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint flags);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryProcessCycleTime(IntPtr process, out ulong cycles);
    [DllImport("user32.dll")] static extern IntPtr SendMessageTimeoutW(
        IntPtr h, uint message, IntPtr wp, IntPtr lp, uint flags, uint ms, out IntPtr result);
    public static IntPtr Window(int processId) {
        IntPtr h = IntPtr.Zero;
        uint owner;
        while ((h = FindWindowEx(IntPtr.Zero, h, "StratanoteNative", null)) != IntPtr.Zero)
            if (GetWindowThreadProcessId(h, out owner) != 0 && owner == processId) return h;
        throw new Exception("No native fixture window owned by the launched process.");
    }
    // Exercise the app's focus handler without taking actual keyboard focus.
    public static void SimulateFocus(int processId, bool focused) {
        IntPtr h = Window(processId), ignored;
        if (MonitorFromWindow(h, 0) != IntPtr.Zero) throw new Exception("Expected an offscreen fixture.");
        if (SendMessageTimeoutW(h, focused ? 7u : 8u, IntPtr.Zero, IntPtr.Zero, 3, 5000, out ignored) == IntPtr.Zero)
            throw new Exception("Focus simulation timed out.");
    }
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenThread(uint access, bool inherit, uint thread);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool QueryThreadCycleTime(IntPtr thread, out ulong cycles);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    public static ulong UiCycles(int processId) {
        uint owner;
        uint tid = GetWindowThreadProcessId(Window(processId), out owner);
        if (tid == 0 || owner != processId) throw new Exception("Test window changed.");
        IntPtr thread = OpenThread(0x0800, false, tid); // THREAD_QUERY_LIMITED_INFORMATION
        if (thread == IntPtr.Zero) throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        try {
            ulong cycles;
            if (!QueryThreadCycleTime(thread, out cycles))
                throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
            return cycles;
        } finally { CloseHandle(thread); }
    }
    public static ulong Cycles(Process process) {
        ulong cycles;
        if (!QueryProcessCycleTime(process.Handle, out cycles))
            throw new System.ComponentModel.Win32Exception(Marshal.GetLastWin32Error());
        return cycles;
    }
    // Sample the graph half as well as writing the screenshot. The wheel
    // timings are usable only if zoom actually changes the picture.
    static int Capture(IntPtr h, Rectangle bounds, string path) {
        using (var image = new Bitmap(bounds.Width, bounds.Height)) {
            using (var g = Graphics.FromImage(image)) {
                IntPtr dc = g.GetHdc();
                try {
                    if (!PrintWindow(h, dc, 1)) throw new Exception("PW_CLIENTONLY failed.");
                } finally { g.ReleaseHdc(dc); }
            }
            bool blank = true;
            int bg = image.GetPixel(0, 0).ToArgb(), hash = 0;
            for (int y = 0; y < bounds.Height; y += 8)
                for (int x = 0; x < bounds.Width; x += 8) {
                    int px = image.GetPixel(x, y).ToArgb();
                    if (px != bg) blank = false;
                    if (x > bounds.Width * 2 / 3) hash = unchecked(hash * 31 + px);
                }
            if (blank) throw new Exception("Blank native screenshot.");
            if (!String.IsNullOrEmpty(path)) image.Save(path, System.Drawing.Imaging.ImageFormat.Png);
            return hash;
        }
    }
    static void WheelAndPaint(IntPtr h, int at, int delta) {
        IntPtr ignored;
        if (SendMessageTimeoutW(h, 0x020A, (IntPtr)(delta << 16), (IntPtr)at, 3, 1000, out ignored) == IntPtr.Zero ||
            SendMessageTimeoutW(h, 0x000F, IntPtr.Zero, IntPtr.Zero, 3, 1000, out ignored) == IntPtr.Zero)
            throw new Exception("Native wheel or paint timed out.");
    }
    public static double[] Screenshot(int processId, string path, bool probeZoom) {
        var work = Task.Factory.StartNew(() => {
            IntPtr prior = SetThreadDpiAwarenessContext((IntPtr)(-4));
            try {
                IntPtr h = Window(processId);
                Rectangle r;
                if (!GetClientRect(h, out r) || r.Width < 1 || r.Height < 1 || (long)r.Width * r.Height > 24000000)
                    throw new Exception("Invalid client size.");
                int start = Capture(h, r, path);
                if (!probeZoom) return new double[] { r.Width, r.Height };
                Point p = new Point(4 * r.Width / 5, r.Height / 2);
                if (!ClientToScreen(h, ref p)) throw new Exception("Cannot locate graph.");
                int at = (p.Y << 16) | (p.X & 65535);
                WheelAndPaint(h, at, 120);
                if (Capture(h, r, null) == start) throw new Exception("Graph did not zoom.");
                double[] times = new double[21];
                for (int i = 0; i < times.Length; i++) {
                    var t = Stopwatch.StartNew();
                    WheelAndPaint(h, at, i % 2 == 0 ? -120 : 120);
                    times[i] = t.Elapsed.TotalMilliseconds;
                }
                Array.Sort(times);
                return new double[] { r.Width, r.Height, times[10], times[19] };
            } finally { SetThreadDpiAwarenessContext(prior); }
        });
        if (!work.Wait(10000)) throw new Exception("Client capture or zoom probe timed out.");
        return work.Result;
    }
}
'@
}
