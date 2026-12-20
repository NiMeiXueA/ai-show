param(
  [int]$Port = 19847,
  [string]$PetConfigPath = ""
)

Add-Type -AssemblyName PresentationFramework
Add-Type -AssemblyName PresentationCore
Add-Type -AssemblyName WindowsBase
Add-Type -AssemblyName System.Net.Http
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
try {
  Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Win32Focus {
  [StructLayout(LayoutKind.Sequential)]
  public struct LASTINPUTINFO {
    public uint cbSize;
    public uint dwTime;
  }
  [DllImport("user32.dll")] public static extern bool GetLastInputInfo(ref LASTINPUTINFO plii);
  [DllImport("shell32.dll")] public static extern int SHQueryUserNotificationState(out int pquns);
  public static uint GetIdleSeconds() {
    try {
      LASTINPUTINFO lii = new LASTINPUTINFO();
      lii.cbSize = (uint)Marshal.SizeOf(typeof(LASTINPUTINFO));
      if (GetLastInputInfo(ref lii)) {
        uint diff = unchecked((uint)Environment.TickCount - lii.dwTime);
        return diff / 1000u;
      }
    } catch {}
    return 0;
  }
  public static int GetNotificationState() {
    try {
      int qns = 5;
      if (SHQueryUserNotificationState(out qns) == 0) return qns;
    } catch {}
    return 5;
  }
  [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern bool ShowWindowAsync(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hWnd, int nCmdShow);
  [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr hWnd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
  [DllImport("user32.dll")] public static extern int GetWindowLong(IntPtr hWnd, int nIndex);
  [DllImport("user32.dll")] public static extern int SetWindowLong(IntPtr hWnd, int nIndex, int dwNewLong);
  [DllImport("user32.dll", EntryPoint="SetWindowLongPtr")] public static extern IntPtr SetWindowLongPtr64(IntPtr hWnd, int nIndex, IntPtr dwNewLong);
  public static void MakeUnownedToolWindow(IntPtr hwnd) {
    if (hwnd == IntPtr.Zero) return;
    try {
      const int GWL_EXSTYLE = -20;
      const int GWLP_HWNDPARENT = -8;
      const int WS_EX_TOOLWINDOW = 0x00000080;
      const int WS_EX_APPWINDOW = 0x00040000;
      int ex = GetWindowLong(hwnd, GWL_EXSTYLE);
      SetWindowLong(hwnd, GWL_EXSTYLE, (ex | WS_EX_TOOLWINDOW) & ~WS_EX_APPWINDOW);
      if (IntPtr.Size == 8) SetWindowLongPtr64(hwnd, GWLP_HWNDPARENT, IntPtr.Zero);
      else SetWindowLong(hwnd, GWLP_HWNDPARENT, 0);
    } catch {}
  }

  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
  [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
  [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT rect);
  [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT pt);
  [DllImport("user32.dll")] public static extern short GetAsyncKeyState(int vKey);

  public static bool IsCtrlDown() {
    return (GetAsyncKeyState(0x11) & 0x8000) != 0;
  }

  // Physical-pixel test, so it stays right under any DPI scaling.
  public static bool IsCursorOverWindow(IntPtr hwnd) {
    if (hwnd == IntPtr.Zero) return false;
    RECT r; POINT p;
    if (!GetWindowRect(hwnd, out r) || !GetCursorPos(out p)) return false;
    return p.X >= r.Left && p.X < r.Right && p.Y >= r.Top && p.Y < r.Bottom;
  }

  // WS_EX_TRANSPARENT on a layered window lets mouse input fall through to the window below.
  public static void SetClickThrough(IntPtr hwnd, bool on) {
    if (hwnd == IntPtr.Zero) return;
    const int GWL_EXSTYLE = -20;
    const int WS_EX_TRANSPARENT = 0x00000020;
    const int WS_EX_LAYERED = 0x00080000;
    int ex = GetWindowLong(hwnd, GWL_EXSTYLE);
    int next = on ? (ex | WS_EX_TRANSPARENT | WS_EX_LAYERED) : (ex & ~WS_EX_TRANSPARENT);
    if (next != ex) SetWindowLong(hwnd, GWL_EXSTYLE, next);
  }
}

[ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("a5cd92ff-29be-454c-8d04-d82879fb3f1b")]
public interface IVirtualDesktopManager {
  int IsWindowOnCurrentVirtualDesktop(IntPtr topLevelWindow, out bool onCurrentDesktop);
  int GetWindowDesktopId(IntPtr topLevelWindow, out Guid desktopId);
  int MoveWindowToDesktop(IntPtr topLevelWindow, ref Guid desktopId);
}

public static class VdHelper {
  private static readonly Guid ClsidVdm = new Guid("aa509086-5ca9-4c25-8f95-589d3c07b48a");
  private static IVirtualDesktopManager _vdm;
  private static IVirtualDesktopManager Vdm {
    get {
      if (_vdm == null) {
        var t = Type.GetTypeFromCLSID(ClsidVdm);
        _vdm = (IVirtualDesktopManager)Activator.CreateInstance(t);
      }
      return _vdm;
    }
  }
  public static bool IsOnCurrentDesktop(IntPtr hwnd) {
    if (hwnd == IntPtr.Zero) return true;
    try {
      bool onCurrent;
      int hr = Vdm.IsWindowOnCurrentVirtualDesktop(hwnd, out onCurrent);
      return hr == 0 ? onCurrent : true;
    } catch { return true; }
  }
  public static bool MoveToForegroundDesktop(IntPtr hwnd) {
    if (hwnd == IntPtr.Zero) return false;
    try {
      IntPtr fg = Win32Focus.GetForegroundWindow();
      if (fg == IntPtr.Zero || fg == hwnd) return false;
      Guid did;
      if (Vdm.GetWindowDesktopId(fg, out did) == 0 && did != Guid.Empty) {
        return Vdm.MoveWindowToDesktop(hwnd, ref did) == 0;
      }
    } catch {}
    return false;
  }
}
"@ -ErrorAction SilentlyContinue
} catch {}

# ---- Desktop interaction engine (C#): cursor, key-rate counter, system stats, window surfaces & roaming physics ----
# BEGIN PET-DESK-CS
$script:petDeskCs = @"
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class PetSense {
  [StructLayout(LayoutKind.Sequential)] public struct PT { public int X; public int Y; }
  [StructLayout(LayoutKind.Sequential)] public struct RC { public int Left; public int Top; public int Right; public int Bottom; }
  [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int cbSize; public RC rcMonitor; public RC rcWork; public uint dwFlags; }
  [StructLayout(LayoutKind.Sequential)] struct MSG { public IntPtr hwnd; public uint message; public IntPtr wParam; public IntPtr lParam; public uint time; public PT pt; }
  [StructLayout(LayoutKind.Sequential)] class MEMSTATUS {
    public uint dwLength; public uint dwMemoryLoad;
    public ulong t1, a1, t2, a2, t3, a3, ae;
    public MEMSTATUS() { dwLength = (uint)Marshal.SizeOf(typeof(MEMSTATUS)); }
  }
  delegate IntPtr LLProc(int nCode, IntPtr wParam, IntPtr lParam);

  [DllImport("user32.dll")] static extern bool GetCursorPos(out PT pt);
  [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
  [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RC r);
  [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h, int idx);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h, uint flags);
  [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr hm, ref MONITORINFO mi);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, StringBuilder sb, int max);
  [DllImport("user32.dll")] public static extern uint GetClipboardSequenceNumber();
  [DllImport("kernel32.dll")] static extern bool GetSystemTimes(out long idle, out long kernel, out long user);
  [DllImport("kernel32.dll")] static extern bool GlobalMemoryStatusEx([In, Out] MEMSTATUS m);
  [DllImport("user32.dll")] static extern IntPtr SetWindowsHookEx(int id, LLProc fn, IntPtr hMod, uint tid);
  [DllImport("user32.dll")] static extern bool UnhookWindowsHookEx(IntPtr h);
  [DllImport("user32.dll")] static extern IntPtr CallNextHookEx(IntPtr h, int n, IntPtr w, IntPtr l);
  [DllImport("user32.dll")] static extern int GetMessage(out MSG m, IntPtr h, uint a, uint b);
  [DllImport("user32.dll")] static extern bool PostThreadMessage(uint tid, uint msg, IntPtr w, IntPtr l);
  [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
  [DllImport("kernel32.dll", CharSet = CharSet.Unicode)] static extern IntPtr GetModuleHandle(string name);

  public static string ClassOf(IntPtr h) {
    StringBuilder sb = new StringBuilder(128);
    GetClassName(h, sb, sb.Capacity);
    return sb.ToString();
  }

  // ---- cursor (physical px) ----
  public static int CursorX, CursorY;
  public static double CursorSpeed; // px per second, smoothed
  static int _lastCx, _lastCy, _lastCt, _stillSince;
  public static void PollCursor() {
    PT p;
    if (!GetCursorPos(out p)) return;
    int now = Environment.TickCount;
    if (_lastCt != 0) {
      int dt = now - _lastCt;
      double dx = p.X - _lastCx, dy = p.Y - _lastCy;
      double d = Math.Sqrt(dx * dx + dy * dy);
      if (dt > 0) CursorSpeed = CursorSpeed * 0.4 + (d * 1000.0 / dt) * 0.6;
      if (d > 2) _stillSince = now;
    } else {
      _stillSince = now;
    }
    _lastCx = p.X; _lastCy = p.Y; _lastCt = now;
    CursorX = p.X; CursorY = p.Y;
  }
  public static int CursorStillMs { get { return Environment.TickCount - _stillSince; } }

  // ---- foreground window ----
  static IntPtr _fgH = IntPtr.Zero;
  static string _fgName = "";
  public static string ForegroundProcessName(int selfPid) {
    IntPtr h = GetForegroundWindow();
    if (h == IntPtr.Zero) return "";
    if (h == _fgH) return _fgName;
    uint pid;
    GetWindowThreadProcessId(h, out pid);
    string name = "";
    if (pid != 0 && pid == (uint)selfPid) {
      name = "__self";
    } else if (pid != 0) {
      try { using (Process p = Process.GetProcessById((int)pid)) { name = p.ProcessName.ToLowerInvariant(); } } catch { }
    }
    _fgH = h; _fgName = name;
    return name;
  }

  // Borderless window covering the whole monitor the pet is on (games, F11 video, slideshows).
  public static bool IsFullscreenOnMyMonitor(IntPtr self) {
    IntPtr h = GetForegroundWindow();
    if (h == IntPtr.Zero || h == self) return false;
    string cls = ClassOf(h);
    if (cls == "Progman" || cls == "WorkerW" || cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd") return false;
    int style = GetWindowLong(h, -16);
    if ((style & 0x00C00000) == 0x00C00000) return false; // has a caption: a normal or maximized window
    RC r;
    if (!GetWindowRect(h, out r)) return false;
    IntPtr hm = MonitorFromWindow(h, 2);
    if (self != IntPtr.Zero && MonitorFromWindow(self, 2) != hm) return false;
    MONITORINFO mi = new MONITORINFO();
    mi.cbSize = Marshal.SizeOf(typeof(MONITORINFO));
    if (!GetMonitorInfo(hm, ref mi)) return false;
    return r.Left <= mi.rcMonitor.Left && r.Top <= mi.rcMonitor.Top && r.Right >= mi.rcMonitor.Right && r.Bottom >= mi.rcMonitor.Bottom;
  }

  // ---- system stats ----
  static long _pi, _pk, _pu;
  static bool _cpuInit;
  public static double SampleCpu() {
    long i, k, u;
    if (!GetSystemTimes(out i, out k, out u)) return -1;
    if (!_cpuInit) { _pi = i; _pk = k; _pu = u; _cpuInit = true; return -1; }
    long di = i - _pi, dk = k - _pk, du = u - _pu;
    _pi = i; _pk = k; _pu = u;
    long tot = dk + du;
    if (tot <= 0) return -1;
    double v = (tot - di) * 100.0 / tot;
    return v < 0 ? 0 : (v > 100 ? 100 : v);
  }
  public static int MemoryLoad() {
    MEMSTATUS m = new MEMSTATUS();
    return GlobalMemoryStatusEx(m) ? (int)m.dwMemoryLoad : -1;
  }

  // ---- key-rate counter ----
  // A low-level keyboard hook on its own thread with its own message loop, so a busy UI thread can never
  // delay system-wide keyboard input. It only counts key-down events; which key was pressed is never read.
  static LLProc _kbProc = new LLProc(KbCallback);
  static Thread _kbThread;
  static uint _kbTid;
  static int _keys;
  public static int KeyCount { get { return Thread.VolatileRead(ref _keys); } }
  public static bool KeyCounterRunning { get { return _kbThread != null; } }
  public static void StartKeyCounter() {
    if (_kbThread != null) return;
    Thread t = new Thread(KbLoop);
    t.IsBackground = true;
    t.Name = "PetKeyCounter";
    _kbThread = t;
    t.Start();
  }
  public static void StopKeyCounter() {
    if (_kbThread == null) return;
    _kbThread = null;
    for (int i = 0; i < 50 && _kbTid == 0; i++) Thread.Sleep(10);
    uint tid = _kbTid;
    if (tid != 0) PostThreadMessage(tid, 0x0012, IntPtr.Zero, IntPtr.Zero);
  }
  static void KbLoop() {
    uint me = GetCurrentThreadId();
    _kbTid = me;
    IntPtr hook = SetWindowsHookEx(13, _kbProc, GetModuleHandle(null), 0);
    MSG m;
    while (GetMessage(out m, IntPtr.Zero, 0, 0) > 0) { }
    if (hook != IntPtr.Zero) UnhookWindowsHookEx(hook);
    if (_kbTid == me) _kbTid = 0;
  }
  static IntPtr KbCallback(int n, IntPtr w, IntPtr l) {
    if (n >= 0) {
      long msg = w.ToInt64();
      if (msg == 0x100 || msg == 0x104) Interlocked.Increment(ref _keys);
    }
    return CallNextHookEx(IntPtr.Zero, n, w, l);
  }
}

public static class PetRoam {
  [StructLayout(LayoutKind.Sequential)] public struct RC { public int Left; public int Top; public int Right; public int Bottom; }
  [StructLayout(LayoutKind.Sequential)] struct PT { public int X; public int Y; }
  [StructLayout(LayoutKind.Sequential)] struct MONITORINFO { public int cbSize; public RC rcMonitor; public RC rcWork; public uint dwFlags; }
  delegate bool EnumProc(IntPtr h, IntPtr l);
  [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
  [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
  [DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
  [DllImport("user32.dll")] static extern bool IsWindow(IntPtr h);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RC r);
  [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h, int idx);
  [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(PT pt, uint flags);
  [DllImport("user32.dll")] static extern bool GetMonitorInfo(IntPtr hm, ref MONITORINFO mi);
  [DllImport("user32.dll")] static extern int GetSystemMetrics(int i);
  [DllImport("dwmapi.dll", EntryPoint = "DwmGetWindowAttribute")] static extern int DwmGetIntAttr(IntPtr h, int attr, out int v, int size);

  public const int Off = 0, Falling = 1, Standing = 2, Walking = 3, Dragging = 4;
  public static int Mode = Off;
  public static double X, FeetY, Vx, Vy; // physical px; X = pet center, FeetY = where the paws touch
  public static int Facing = -1;
  public static IntPtr Self = IntPtr.Zero;
  public static IntPtr StandHwnd = IntPtr.Zero; // Zero while on the taskbar "floor"
  public static string LastEvent = "";
  public static double LandSpeed;
  public static bool Perching;          // lying on top of a window
  static int _perchUntil;
  static bool _fromDrag;
  static double _petH = 106;
  public static int WindowCount { get { return _wins.Count; } }

  struct Win { public IntPtr H; public RC R; public bool Surface; }
  static List<Win> _wins = new List<Win>();
  static EnumProc _enumCb = new EnumProc(ScanOne);
  static RC _standRect;
  static int _nextDecisionAt, _walkUntil, _lastScan;
  static double _walkTarget = double.NaN;
  static Random _rng = new Random();

  public static void Enter(IntPtr self, double x, double feet) {
    Self = self; X = x; FeetY = feet; Vx = 0; Vy = 0; _lastScan = 0;
    StartFall();
  }
  public static void Exit() { Mode = Off; StandHwnd = IntPtr.Zero; _walkTarget = double.NaN; Perching = false; }
  public static void StartFall() { Mode = Falling; StandHwnd = IntPtr.Zero; _walkTarget = double.NaN; Perching = false; }
  public static void Hop(double vx, double vy) {
    if (Mode == Off || Mode == Dragging) return;
    Vx = vx; Vy = vy; _fromDrag = false;
    StartFall();
  }

  // ---- drag & throw (the drag itself is driven by PetEngine) ----
  public static void BeginDrag() { if (Mode == Off) return; Mode = Dragging; StandHwnd = IntPtr.Zero; Perching = false; _walkTarget = double.NaN; }
  // Let go at (x, feet) with a release velocity in px per 40 ms tick.
  public static void Throw(double x, double feet, double vx, double vy, double s) {
    if (Mode == Off) return;
    X = x; FeetY = feet;
    Vx = Clamp(vx, -45 * s, 45 * s);
    Vy = Clamp(vy, -45 * s, 30 * s);
    StartFall();
    _fromDrag = true;
    // Dropped (gently) on a window's top edge, paws a bit above or below it: grab on and lie there.
    if (Math.Abs(Vx) < 14 * s && Math.Abs(Vy) < 14 * s) {
      Scan(); _lastScan = Environment.TickCount;
      RC wa = WorkAt(X, FeetY - 20 * s);
      double top; IntPtr h; RC r;
      // anywhere from "hovering 80 px above the edge" to "whole body over the top part of the window"
      if (FindGrab(X, FeetY, 170 * s, 80 * s, wa.Top + _petH, out top, out h, out r) && top < wa.Bottom)
        Land(X, top, h, r, s, Environment.TickCount);
    }
  }
  static double Clamp(double v, double lo, double hi) { return v < lo ? lo : (v > hi ? hi : v); }

  // ---- window surfaces ----
  static void Scan() { _wins.Clear(); EnumWindows(_enumCb, IntPtr.Zero); }
  static bool ScanOne(IntPtr h, IntPtr l) {
    if (h == Self || !IsWindowVisible(h) || IsIconic(h)) return true;
    int cloaked;
    if (DwmGetIntAttr(h, 14, out cloaked, 4) == 0 && cloaked != 0) return true; // other virtual desktop / hidden UWP
    int ex = GetWindowLong(h, -20);
    if ((ex & 0x20) != 0) return true; // WS_EX_TRANSPARENT: click-through overlays never block
    RC r;
    if (!GetWindowRect(h, out r)) return true;
    int w = r.Right - r.Left, ht = r.Bottom - r.Top;
    if (w < 30 || ht < 20) return true;
    string cls = PetSense.ClassOf(h);
    if (cls == "Progman" || cls == "WorkerW") return true;
    bool tool = (ex & 0x80) != 0;
    if (tool && (ex & 0x08000000) != 0 && (ex & 0x00080000) != 0) return true; // no-activate layered tool overlay
    Win wi;
    wi.H = h; wi.R = r;
    wi.Surface = !tool && w >= 150 && cls != "Shell_TrayWnd" && cls != "Shell_SecondaryTrayWnd"
                 && cls != "#32768" && cls != "tooltips_class32";
    _wins.Add(wi);
    return true;
  }
  // EnumWindows walks top-to-bottom in Z order, so only windows before idx can cover it.
  static bool Visible(int idx, int x, int y) {
    for (int j = 0; j < idx; j++) {
      RC o = _wins[j].R;
      if (x >= o.Left && x < o.Right && y >= o.Top && y < o.Bottom) return false;
    }
    return true;
  }
  static bool StillVisible(IntPtr h, double x, int top) {
    for (int i = 0; i < _wins.Count; i++) if (_wins[i].H == h) return Visible(i, (int)x, top + 2);
    return true;
  }
  static bool FindLanding(double x, double y0, double y1, double minTop, out double top, out IntPtr h, out RC rect) {
    top = double.MaxValue; h = IntPtr.Zero; rect = new RC();
    bool found = false;
    int xi = (int)x;
    for (int i = 0; i < _wins.Count; i++) {
      Win w = _wins[i];
      if (!w.Surface || xi < w.R.Left + 6 || xi > w.R.Right - 6) continue;
      double t = w.R.Top;
      if (t < y0 - 1 || t > y1 || t < minTop || t >= top) continue;
      if (!Visible(i, xi, w.R.Top + 2)) continue;
      top = t; h = w.H; rect = w.R; found = true;
    }
    return found;
  }
  // The visible window top closest to the paws, within [feet - above, feet + below].
  static bool FindGrab(double x, double feet, double above, double below, double minTop, out double top, out IntPtr h, out RC rect) {
    top = 0; h = IntPtr.Zero; rect = new RC();
    bool found = false; double best = double.MaxValue;
    int xi = (int)x;
    for (int i = 0; i < _wins.Count; i++) {
      Win w = _wins[i];
      if (!w.Surface || xi < w.R.Left + 6 || xi > w.R.Right - 6) continue;
      double t = w.R.Top;
      if (t < feet - above || t > feet + below || t < minTop) continue;
      if (!Visible(i, xi, w.R.Top + 2)) continue;
      double d = Math.Abs(t - feet);
      if (d >= best) continue;
      best = d; top = t; h = w.H; rect = w.R; found = true;
    }
    return found;
  }
  static RC WorkAt(double x, double y) {
    PT p; p.X = (int)x; p.Y = (int)y;
    IntPtr hm = MonitorFromPoint(p, 2);
    MONITORINFO mi = new MONITORINFO();
    mi.cbSize = Marshal.SizeOf(typeof(MONITORINFO));
    if (GetMonitorInfo(hm, ref mi)) return mi.rcWork;
    RC r; r.Left = 0; r.Top = 0; r.Right = GetSystemMetrics(0); r.Bottom = GetSystemMetrics(1);
    return r;
  }

  // One step. s = DPI scale, petH = pet height in px, cx/cy = cursor, stillMs = how long the cursor rested,
  // k = elapsed time in 40 ms units (velocities are kept in px per 40 ms).
  public static void Tick(double s, double petH, bool wander, bool chase, int cx, int cy, int stillMs, double k) {
    LastEvent = "";
    _petH = petH;
    if (Mode == Off || Mode == Dragging) return;
    int now = Environment.TickCount;
    bool scanned = false;
    if (_lastScan == 0 || now - _lastScan > 250) { Scan(); _lastScan = now; scanned = true; }
    double half = 40 * s;
    RC wa = WorkAt(X, FeetY - 20 * s);
    double minTop = wa.Top + petH;
    int vx0 = GetSystemMetrics(76), vw = GetSystemMetrics(78);
    double vl = vx0 + half, vr = vx0 + vw - half;

    if (Mode == Falling) { StepFall(s, wa, petH, minTop, vl, vr, now, k); return; }

    double surfL, surfR;
    if (StandHwnd != IntPtr.Zero) {
      RC r;
      if (!IsWindow(StandHwnd) || !IsWindowVisible(StandHwnd) || IsIconic(StandHwnd) || !GetWindowRect(StandHwnd, out r)) {
        StartFall(); LastEvent = "lost"; return;
      }
      if (r.Left != _standRect.Left || r.Top != _standRect.Top || r.Right != _standRect.Right) {
        if (r.Right - r.Left == _standRect.Right - _standRect.Left) X += r.Left - _standRect.Left; // window dragged: ride along
        FeetY = r.Top;
        _standRect = r;
      }
      if (r.Top < minTop) { StartFall(); LastEvent = "lost"; return; }
      if (X < r.Left || X > r.Right) { StartFall(); return; }
      if (scanned && !StillVisible(StandHwnd, X, r.Top)) { StartFall(); LastEvent = "covered"; return; }
      surfL = r.Left; surfR = r.Right;
    } else {
      FeetY = wa.Bottom;
      surfL = wa.Left; surfR = wa.Right;
    }

    if (Mode == Walking) {
      double speed = 1.7 * s;
      if (!double.IsNaN(_walkTarget)) {
        double d = _walkTarget - X;
        if (Math.Abs(d) < 6 * s) {
          Mode = Standing; _walkTarget = double.NaN; _nextDecisionAt = now + 1800; LastEvent = "arrived";
        } else {
          Facing = d > 0 ? 1 : -1;
          speed = 2.6 * s;
        }
      } else if (now - _walkUntil >= 0) {
        Mode = Standing; _nextDecisionAt = now + _rng.Next(1500, 5000);
      }
      if (Mode == Walking) {
        double nx = X + Facing * speed * k;
        double edgeL = surfL + 10 * s, edgeR = surfR - 10 * s;
        if (StandHwnd == IntPtr.Zero) { edgeL = Math.Max(edgeL, wa.Left + half); edgeR = Math.Min(edgeR, wa.Right - half); }
        if (nx < edgeL || nx > edgeR) {
          if (StandHwnd != IntPtr.Zero && double.IsNaN(_walkTarget) && _rng.NextDouble() < 0.3) {
            X = nx; StartFall(); Vx = Facing * 1.5 * s; LastEvent = "jumpoff"; return; // walk off the ledge
          }
          Facing = -Facing; _walkTarget = double.NaN;
          nx = Math.Max(edgeL, Math.Min(edgeR, X));
        }
        X = nx;
      }
    }

    if (Perching) {
      if (Mode != Standing || StandHwnd == IntPtr.Zero) Perching = false;
      else if (now - _perchUntil >= 0) { Perching = false; _nextDecisionAt = now + _rng.Next(800, 2000); LastEvent = "unperch"; }
      else return; // lying on the window: no wandering, no chasing
    }

    if (chase && double.IsNaN(_walkTarget)) {
      double dx = cx - X, dy = cy - FeetY;
      if (stillMs > 1200 && stillMs < 8000 && dy < 40 * s && dy > -260 * s
          && Math.Abs(dx) > 70 * s && Math.Abs(dx) < 700 * s && cx > surfL && cx < surfR
          && _rng.NextDouble() < 0.05 * k) {
        _walkTarget = cx - Math.Sign(dx) * 40 * s;
        Facing = dx > 0 ? 1 : -1;
        Mode = Walking;
        LastEvent = "chase";
      }
    }

    if (Mode == Standing && wander && now - _nextDecisionAt >= 0) {
      double roll = _rng.NextDouble();
      if (roll < 0.45) {
        Mode = Walking; Facing = _rng.NextDouble() < 0.5 ? -1 : 1;
        _walkUntil = now + _rng.Next(1200, 4500); _walkTarget = double.NaN;
      } else if (roll < 0.58) {
        Hop(Facing * 2.0 * s, -10 * s); LastEvent = "hop"; return;
      } else if (roll < 0.68 && StandHwnd != IntPtr.Zero) {
        Perching = true; _perchUntil = now + _rng.Next(15000, 40000); LastEvent = "perch"; return;
      }
      _nextDecisionAt = now + _rng.Next(2500, 7000);
    }
  }

  static void StepFall(double s, RC wa, double petH, double minTop, double vl, double vr, int now, double k) {
    Vy += 1.2 * s * k;
    if (Vy > 38 * s) Vy = 38 * s;
    double nx = X + Vx * k;
    Vx *= Math.Pow(0.985, k);
    if (nx < vl) { nx = vl; Vx = Math.Abs(Vx) * 0.5; LastEvent = "bonk"; }
    if (nx > vr) { nx = vr; Vx = -Math.Abs(Vx) * 0.5; LastEvent = "bonk"; }
    double ny = FeetY + Vy * k;
    double ceil = wa.Top + petH * 0.8;
    if (ny < ceil) { ny = Math.Max(ny, Math.Min(FeetY, ceil)); if (Vy < 0) Vy = 0; } // stop rising, never snap down
    if (Vy > 0) {
      double top; IntPtr h; RC r;
      double floor = wa.Bottom;
      if (FindLanding(nx, FeetY, ny, minTop, out top, out h, out r) && top <= floor) { Land(nx, top, h, r, s, now); return; }
      if (ny >= floor) {
        double fx = Math.Max(wa.Left + 40 * s, Math.Min(wa.Right - 40 * s, nx));
        Land(fx, floor, IntPtr.Zero, new RC(), s, now);
        return;
      }
    }
    X = nx; FeetY = ny;
  }
  static void Land(double x, double top, IntPtr h, RC r, double s, int now) {
    LandSpeed = Vy / s;
    X = x; FeetY = top; StandHwnd = h; _standRect = r; Vx = 0; Vy = 0;
    Mode = Standing;
    _nextDecisionAt = now + _rng.Next(1200, 3500);
    LastEvent = LandSpeed > 30 ? "hardland" : "landed";
    if (_fromDrag && h != IntPtr.Zero && LandSpeed <= 30) {
      Perching = true; _perchUntil = now + _rng.Next(25000, 60000); LastEvent = "perch";
    }
    _fromDrag = false;
  }
}
// ---------------------------------------------------------------------------------------------
// PetEngine: everything that runs every frame lives here, so PowerShell only does low-frequency work.
// PowerShell pushes state in (Sync-Engine); the engine draws poses, plays custom frames, steps the
// roaming physics, applies click-through and polls visibility on a background thread.
// ---------------------------------------------------------------------------------------------
public class PetEngine {
  [DllImport("user32.dll")] static extern short GetAsyncKeyState(int vKey);
  [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h, int idx);
  [DllImport("user32.dll")] static extern int SetWindowLong(IntPtr h, int idx, int v);
  [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out PetSense.RC r);
  [DllImport("user32.dll")] static extern bool GetCursorPos(out PetSense.PT p);
  [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);

  // ---- state pushed from PowerShell ----
  public string PetState = "idle", SessionAction = "", WaitAccent = "#38BDF8", CustomFacing = "none";
  public bool Worried, Dnd, IsConvWaiting, Hidden, IsDragging, IsHovered, QuietFullscreen, RoamActive;
  public bool FocusApp, CpuHot, LowBattery, ClickThrough;
  public bool EyeFollow = true, Chase = true, Wander = true, Session = true, Typing = true, SystemSense = true, Hunger = true;
  public int TypingLevel;
  public double Satiety = double.NaN, DpiScale = 1.0;
  public DateTime PettedUntil, StretchUntil, DoneJumpUntil, YawnUntil, EatUntil, DragOverUntil, ChargeFlashUntil;
  public IntPtr SelfHwnd = IntPtr.Zero;
  public int Port;
  public Action<bool> OnDragEnd;         // roam drag released; true = it moved (false = a click)
  public Action<bool> OnVisibility;      // backend asked to hide / show the pet
  public Action<string> OnSummary;       // /pet-summary fetched off-thread

  // ---- read by PowerShell ----
  public double FeetOffsetDip = 12.0;
  public string AppliedKey = "";
  public double LastFrameMs;

  // ---- internal ----
  double _t;
  DateTime _startledUntil, _lastStartleAt, _landSquashUntil, _dizzyUntil, _nextBlinkAt = DateTime.UtcNow.AddSeconds(5), _blinkEndAt;
  double _eyeOx, _eyeOy, _bodyW = 74.0;
  bool _ctApplied;
  System.Windows.Threading.DispatcherTimer _timer, _motion;
  System.Diagnostics.Stopwatch _sw = new System.Diagnostics.Stopwatch();
  System.Diagnostics.Stopwatch _clock = System.Diagnostics.Stopwatch.StartNew();
  double _lastMotionMs, _sinkDip;
  Dictionary<string, System.Windows.Media.Brush> _brushes = new Dictionary<string, System.Windows.Media.Brush>();
  System.Windows.Media.BrushConverter _bc = new System.Windows.Media.BrushConverter();

  System.Windows.Window W;
  System.Windows.UIElement CatCanvas, LeftEyeGroup, RightEyeGroup, LeftEyeX, RightEyeX, Sweat, WaitBadge, Zzz, Sparkles, Hearts, Bowl, Moon, Glasses, YawnMouth, SmileMouth;
  System.Windows.Controls.Image CustomImage;
  System.Windows.Media.ScaleTransform CustomFlip, CatScale, LeftEyeScale, RightEyeScale, IconFlip;
  System.Windows.Media.TranslateTransform FloatT, LeftPaw, RightPaw, IconShift;
  System.Windows.Media.RotateTransform LeftEar, RightEar, IconRot;
  System.Windows.Shapes.Shape Gem;
  System.Windows.Media.Effects.DropShadowEffect ConvGlow;
  System.Windows.FrameworkElement Body, Belly, PetVisual;
  System.Windows.Controls.TextBlock Icon;
  System.Windows.Controls.ContextMenu Menu;

  object F(string n) { return W.FindName(n); }
  public void Bind(System.Windows.Window w) {
    W = w;
    CatCanvas = (System.Windows.UIElement)F("CatCanvas");
    CustomImage = (System.Windows.Controls.Image)F("CustomPetImage");
    CustomFlip = (System.Windows.Media.ScaleTransform)F("CustomFlip");
    FloatT = (System.Windows.Media.TranslateTransform)F("FloatTransform");
    CatScale = (System.Windows.Media.ScaleTransform)F("CatScale");
    LeftEar = (System.Windows.Media.RotateTransform)F("LeftEarRotate");
    RightEar = (System.Windows.Media.RotateTransform)F("RightEarRotate");
    LeftEyeGroup = (System.Windows.UIElement)F("LeftEyeGroup");
    RightEyeGroup = (System.Windows.UIElement)F("RightEyeGroup");
    LeftEyeScale = (System.Windows.Media.ScaleTransform)F("LeftEyeScale");
    RightEyeScale = (System.Windows.Media.ScaleTransform)F("RightEyeScale");
    LeftEyeX = (System.Windows.UIElement)F("LeftEyeX");
    RightEyeX = (System.Windows.UIElement)F("RightEyeX");
    LeftPaw = (System.Windows.Media.TranslateTransform)F("LeftPawTrans");
    RightPaw = (System.Windows.Media.TranslateTransform)F("RightPawTrans");
    Sweat = (System.Windows.UIElement)F("SweatDrop");
    WaitBadge = (System.Windows.UIElement)F("WaitBadge");
    Zzz = (System.Windows.UIElement)F("SleepZzz");
    Sparkles = (System.Windows.UIElement)F("Sparkles");
    Hearts = (System.Windows.UIElement)F("PettedHearts");
    Bowl = (System.Windows.UIElement)F("EmptyBowl");
    Moon = (System.Windows.UIElement)F("DndMoon");
    Gem = (System.Windows.Shapes.Shape)F("ForeheadGem");
    ConvGlow = (System.Windows.Media.Effects.DropShadowEffect)F("ConvCardGlow");
    Glasses = (System.Windows.UIElement)F("Glasses");
    YawnMouth = (System.Windows.UIElement)F("YawnMouth");
    SmileMouth = (System.Windows.UIElement)F("SmileMouth");
    Body = (System.Windows.FrameworkElement)F("BodyEllipse");
    Belly = (System.Windows.FrameworkElement)F("BellyEllipse");
    PetVisual = (System.Windows.FrameworkElement)F("PetVisualContainer");
    Icon = (System.Windows.Controls.TextBlock)F("ActionIcon");
    IconFlip = (System.Windows.Media.ScaleTransform)F("ActionIconFlip");
    IconRot = (System.Windows.Media.RotateTransform)F("ActionIconRotate");
    IconShift = (System.Windows.Media.TranslateTransform)F("ActionIconShift");
    Menu = (System.Windows.Controls.ContextMenu)F("PetContextMenu");
    W.MouseMove += DragMoveEv;
    W.MouseLeftButtonUp += DragUpEv;
    W.LostMouseCapture += LostCapEv;
  }

  public void Start() {
    if (_timer != null) return;
    _timer = new System.Windows.Threading.DispatcherTimer(System.Windows.Threading.DispatcherPriority.Render, W.Dispatcher);
    _timer.Interval = TimeSpan.FromMilliseconds(40);
    _timer.Tick += delegate {
      _sw.Restart();
      try { Frame(); } catch { }
      LastFrameMs = _sw.Elapsed.TotalMilliseconds;
    };
    _timer.Start();
    // Roaming physics gets its own ~60 Hz timer: moving a window costs no re-render, and 25 fps falls looked choppy.
    _motion = new System.Windows.Threading.DispatcherTimer(System.Windows.Threading.DispatcherPriority.Render, W.Dispatcher);
    _motion.Interval = TimeSpan.FromMilliseconds(15);
    _lastMotionMs = _clock.Elapsed.TotalMilliseconds;
    _motion.Tick += delegate { try { Motion(); } catch { } };
    _motion.Start();
  }

  // ============================================================== roaming motion
  void Motion() {
    double nowMs = _clock.Elapsed.TotalMilliseconds;
    double dt = nowMs - _lastMotionMs;
    if (Hidden || !RoamActive || _dragActive || IsDragging) { _lastMotionMs = nowMs; return; }
    if (dt < 1) return;
    _lastMotionMs = nowMs;
    double k = Math.Min(dt, 100.0) / 40.0;
    double s = DpiScale;
    bool calm = PetState == "idle" || PetState == "hungry" || PetState == "working" || PetState == "done";
    PetRoam.Tick(s, 106.0 * s, Wander && calm && !QuietFullscreen, Chase && calm && !QuietFullscreen,
                 PetSense.CursorX, PetSense.CursorY, PetSense.CursorStillMs, k);
    PlaceAtFeet(PetRoam.X, PetRoam.FeetY);
    MaybeSendRoamMoved(W.Left, W.Top, nowMs);
    string ev = PetRoam.LastEvent;
    DateTime now = DateTime.UtcNow;
    if (ev == "landed" || ev == "perch") { if (PetRoam.LandSpeed > 0.5) _landSquashUntil = now.AddMilliseconds(170); }
    else if (ev == "hardland") { _landSquashUntil = now.AddMilliseconds(240); _dizzyUntil = now.AddMilliseconds(1100); }
  }

  // ============================================================== roaming drag (replaces Window.DragMove)
  // DragMove runs the system move loop: positions only reached us through LocationChanged, the release
  // velocity was measured with a 15 ms clock, and Windows could shove the window back on screen when
  // released near the top. Here the window simply follows the cursor and we keep exact samples.
  bool _dragActive, _dragMoved;
  int _grabDx, _grabDy, _pressX, _pressY;
  double[] _dsT = new double[16], _dsX = new double[16], _dsY = new double[16];
  int _dsN;

  public bool BeginRoamDrag() {
    if (!RoamActive || PetRoam.Mode == PetRoam.Off || SelfHwnd == IntPtr.Zero) return false;
    PetSense.PT p; PetSense.RC r;
    if (!GetCursorPos(out p) || !GetWindowRect(SelfHwnd, out r)) return false;
    _grabDx = p.X - r.Left; _grabDy = p.Y - r.Top;
    _pressX = p.X; _pressY = p.Y;
    _dragActive = true; _dragMoved = false; _dsN = 0; _lastWinX = int.MinValue; _lastWinY = int.MinValue;
    W.CaptureMouse();
    return true;
  }
  void DragMoveEv(object sender, System.Windows.Input.MouseEventArgs e) {
    if (!_dragActive) return;
    PetSense.PT p;
    if (!GetCursorPos(out p)) return;
    if (!_dragMoved) {
      if (Math.Abs(p.X - _pressX) < 4 && Math.Abs(p.Y - _pressY) < 4) return;
      _dragMoved = true;
      IsDragging = true;
      PetRoam.BeginDrag();
    }
    SetWindowPos(SelfHwnd, IntPtr.Zero, p.X - _grabDx, p.Y - _grabDy, 0, 0, 0x0001 | 0x0004 | 0x0010);
    int i = _dsN % 16;
    _dsT[i] = _clock.Elapsed.TotalMilliseconds; _dsX[i] = p.X; _dsY[i] = p.Y;
    _dsN++;
  }
  void DragUpEv(object sender, System.Windows.Input.MouseButtonEventArgs e) {
    if (!_dragActive) return;
    e.Handled = true;
    FinishDrag();
  }
  void LostCapEv(object sender, System.Windows.Input.MouseEventArgs e) { if (_dragActive) FinishDrag(); }
  void FinishDrag() {
    _dragActive = false;
    if (W.IsMouseCaptured) W.ReleaseMouseCapture();
    bool moved = _dragMoved;
    _dragMoved = false;
    if (moved) {
      IsDragging = false;
      double s = DpiScale;
      double nowMs = _clock.Elapsed.TotalMilliseconds;
      double vx = 0, vy = 0;
      if (_dsN >= 2) {
        int newest = (_dsN - 1) % 16;
        if (nowMs - _dsT[newest] < 70) {          // still moving when let go
          int oldest = newest, n = Math.Min(_dsN, 16);
          for (int k = 1; k < n; k++) {
            int i = (_dsN - 1 - k) % 16;
            if (_dsT[newest] - _dsT[i] > 90) break;
            oldest = i;
          }
          double dt = _dsT[newest] - _dsT[oldest];
          if (dt >= 8) { vx = (_dsX[newest] - _dsX[oldest]) / dt * 40.0; vy = (_dsY[newest] - _dsY[oldest]) / dt * 40.0; }
        }
      }
      PetSense.RC r;
      double fx = PetRoam.X, fy = PetRoam.FeetY;
      if (GetWindowRect(SelfHwnd, out r)) { fx = (r.Left + r.Right) / 2.0; fy = r.Bottom - FeetOffsetDip * s; }
      _sinkDip = 0;
      PetRoam.Throw(fx, fy, vx, vy, s);
      _lastMotionMs = nowMs;
      if (PetRoam.LastEvent == "perch") _landSquashUntil = DateTime.UtcNow.AddMilliseconds(170);
    }
    if (OnDragEnd != null) { try { OnDragEnd(moved); } catch { } }
  }

  static readonly System.Windows.Visibility VIS = System.Windows.Visibility.Visible, COL = System.Windows.Visibility.Collapsed;
  static void Show(System.Windows.UIElement e, bool on) {
    if (e == null) return;
    System.Windows.Visibility v = on ? VIS : COL;
    if (e.Visibility != v) e.Visibility = v;
  }
  System.Windows.Media.Brush BrushOf(string hex) {
    System.Windows.Media.Brush b;
    if (!_brushes.TryGetValue(hex, out b)) {
      try { b = (System.Windows.Media.Brush)_bc.ConvertFromString(hex); b.Freeze(); } catch { b = System.Windows.Media.Brushes.White; }
      _brushes[hex] = b;
    }
    return b;
  }

  // ============================================================== frame
  void Frame() {
    if (Hidden) return;
    _t += 0.08;
    double t = _t;
    DateTime now = DateTime.UtcNow;
    string eff = now < PettedUntil ? "petted" : PetState;
    BasePose(eff, now, t);
    Interaction(eff, now, t);
    if (ConvGlow != null) {
      if (IsConvWaiting && !Dnd) { ConvGlow.Opacity = 0.42 + 0.43 * (0.5 + 0.5 * Math.Sin(t * 1.8)); ConvGlow.BlurRadius = 18; }
      else { ConvGlow.Opacity = 0.25; ConvGlow.BlurRadius = 12; }
    }
    ClickThroughStep();
  }

  void BasePose(string eff, DateTime now, double t) {
    CatScale.ScaleX = 1.0; CatScale.ScaleY = 1.0;
    LeftEar.Angle = 0; RightEar.Angle = 0;
    LeftPaw.Y = 0; RightPaw.Y = 0;
    LeftEyeScale.ScaleY = 1.0; RightEyeScale.ScaleY = 1.0;
    Show(LeftEyeGroup, true); Show(RightEyeGroup, true);
    Show(LeftEyeX, false); Show(RightEyeX, false);
    Show(WaitBadge, false); Show(Zzz, false); Show(Sparkles, false); Show(Hearts, false); Show(Bowl, false);
    Show(Sweat, Worried);
    Show(Moon, Dnd);
    switch (eff) {
      case "petted":
        FloatT.Y = Math.Sin(t * 1.5) * 2.5;
        LeftEyeScale.ScaleY = 0.22; RightEyeScale.ScaleY = 0.22;
        Show(Hearts, true);
        System.Windows.Controls.Canvas.SetTop(Hearts, -4 - Math.Sin(t * 2.0) * 4);
        break;
      case "waiting":
        FloatT.Y = Math.Sin(t * 2.4) * 4.5;
        Show(WaitBadge, true);
        if (!Dnd && Gem != null) Gem.Fill = BrushOf(((int)(t * 4)) % 2 == 0 ? WaitAccent : "#FFFFFF");
        break;
      case "error":
        FloatT.Y = 0;
        Show(LeftEyeGroup, false); Show(RightEyeGroup, false);
        Show(LeftEyeX, true); Show(RightEyeX, true);
        if (Gem != null) Gem.Fill = BrushOf("#F43F5E");
        break;
      case "done":
        FloatT.Y = now < DoneJumpUntil ? -10.0 * Math.Abs(Math.Sin(t * 3.0)) : Math.Sin(t) * 3.0;
        LeftEyeScale.ScaleY = 0.22; RightEyeScale.ScaleY = 0.22;
        if (!Dnd) Show(Sparkles, true);
        break;
      case "working":
        FloatT.Y = Math.Sin(t * 2.0) * 3.5;
        LeftPaw.Y = Math.Sin(t * 4.0) * 3.5;
        RightPaw.Y = -Math.Sin(t * 4.0) * 3.5;
        break;
      case "hungry":
        FloatT.Y = Math.Sin(t * 0.8) * 1.75;
        LeftEar.Angle = -28; RightEar.Angle = 28;
        if (((int)(t * 0.5)) % 4 == 0) Show(Bowl, true);
        break;
      case "sleeping": {
        FloatT.Y = 1.5;
        LeftEyeScale.ScaleY = 0.12; RightEyeScale.ScaleY = 0.12;
        double b = 1.0 + 0.03 * Math.Sin(t * 0.45);
        CatScale.ScaleX = b; CatScale.ScaleY = b;
        Show(Zzz, true);
        System.Windows.Controls.Canvas.SetTop(Zzz, 2 - (Math.Sin(t * 0.5) + 1) * 4);
        break;
      }
      default:
        FloatT.Y = Math.Sin(t) * 3.5;
        if (now < StretchUntil) { CatScale.ScaleX = 0.93; CatScale.ScaleY = 1.12; }
        else {
          if (now >= _nextBlinkAt) { _blinkEndAt = now.AddMilliseconds(150); _nextBlinkAt = now.AddMilliseconds(_rng.Next(4000, 7000)); }
          if (now < _blinkEndAt) { LeftEyeScale.ScaleY = 0.1; RightEyeScale.ScaleY = 0.1; }
        }
        break;
    }
  }
  static Random _rng = new Random();

  System.Windows.Point? EyeCenter() {
    try {
      if (PetVisual == null || !PetVisual.IsVisible) return null;
      return PetVisual.PointToScreen(new System.Windows.Point(60, 47));
    } catch { return null; }
  }

  int _lastWinX = int.MinValue, _lastWinY = int.MinValue;
  void PlaceAtFeet(double xPx, double feetPx) {
    double s = DpiScale;
    double l = xPx / s - W.Width / 2.0;
    double tp = feetPx / s - (W.Height - FeetOffsetDip) + _sinkDip;
    if (SelfHwnd != IntPtr.Zero) {
      int ix = (int)Math.Round(l * s);
      int iy = (int)Math.Round(tp * s);
      if (ix != _lastWinX || iy != _lastWinY) {
        _lastWinX = ix; _lastWinY = iy;
        SetWindowPos(SelfHwnd, IntPtr.Zero, ix, iy, 0, 0, 0x0001 | 0x0004 | 0x0010);
      }
    } else {
      if (Math.Abs(W.Left - l) > 0.3) W.Left = l;
      if (Math.Abs(W.Top - tp) > 0.3) W.Top = tp;
    }
  }

  void Interaction(string eff, DateTime now, double t) {
    double s = DpiScale;
    PetSense.PollCursor();

    // Roaming physics runs in Motion(); here we only read where it is
    int roamMode = RoamActive ? PetRoam.Mode : 0;
    bool perch = RoamActive && !IsDragging && roamMode == PetRoam.Standing && PetRoam.Perching;

    // Startle: the cursor whizzes past
    System.Windows.Point? eye = EyeCenter();
    if (Chase && eye.HasValue && !IsDragging && eff != "sleeping" && PetSense.CursorSpeed > 2600 * s && (now - _lastStartleAt).TotalMilliseconds > 3000) {
      double dx = PetSense.CursorX - eye.Value.X, dy = PetSense.CursorY - eye.Value.Y;
      if (Math.Sqrt(dx * dx + dy * dy) < 110 * s) {
        _lastStartleAt = now; _startledUntil = now.AddMilliseconds(650);
        if (roamMode == PetRoam.Standing || roamMode == PetRoam.Walking) PetRoam.Hop(-Math.Sign(dx) * 4.0 * s, -9.0 * s);
      }
    }

    // Custom pet frames
    string customKey = "";
    if (_frames.Count > 0) customKey = UpdateCustom(now, roamMode, eff);
    bool vector = CatCanvas.Visibility == VIS;
    FeetOffsetDip = vector ? 12.0 : 6.0;
    // Lying on a window: sink a little so the front paws hang over its top edge
    double sink = 0;
    if (perch) {
      if (vector) sink = 9.0;
      else if (customKey == "perch") sink = CustomImage.ActualHeight * 0.06;
    }
    _sinkDip += (sink - _sinkDip) * 0.35;
    if (Math.Abs(sink - _sinkDip) < 0.2) _sinkDip = sink;

    bool working = eff == "working" && Session;
    bool sleepyQuiet = QuietFullscreen && !IsHovered;

    // Activity icon
    string icon = "", iconKey = ""; bool spin = false;
    if (working && SessionAction.Length > 0) {
      iconKey = "work_" + SessionAction;
      switch (SessionAction) {
        case "typing": icon = "\U0001F4BB"; break;
        case "running": icon = "⚙️"; spin = true; break;
        case "reading": icon = "\U0001F50D"; break;
        case "delegating": icon = "\U0001F916"; break;
        case "pondering": icon = "\U0001F4AD"; break;
      }
    } else if (Typing && TypingLevel >= 2 && eff == "idle") { icon = "⌨️"; iconKey = "typing"; }
    if (SystemSense && icon.Length == 0) {
      if (CpuHot) { icon = "\U0001F525"; iconKey = "hot"; }
      else if (LowBattery) { icon = "\U0001FAAB"; iconKey = "lowbattery"; }
    }
    if (SystemSense && now < ChargeFlashUntil) { icon = "⚡"; iconKey = ""; }
    if (now < _dizzyUntil) { icon = "\U0001F4AB"; iconKey = "dizzy"; }
    if (now < _startledUntil) { icon = "❗"; iconKey = "startle"; }
    if (now < EatUntil) { icon = "\U0001F356"; iconKey = "eat"; }
    if (now < DragOverUntil) { icon = "\U0001F381"; iconKey = "dragover"; }
    if (customKey.Length > 0 && iconKey.Length > 0 && customKey == iconKey) icon = "";

    // Facing: the drawing faces left (tail on the right), so mirror it while heading right
    bool flip = false;
    if (vector && RoamActive) {
      if (roamMode == PetRoam.Walking) flip = PetRoam.Facing > 0;
      else if (roamMode == PetRoam.Falling && Math.Abs(PetRoam.Vx) > 1.0 * s) flip = PetRoam.Vx > 0;
    }

    if (vector) {
      // Eyes follow the cursor (or act out the session)
      double tx = 0, ty = 0;
      if (working && SessionAction == "reading") { tx = Math.Sin(t * 2.2) * 2.6; ty = 1.0; }
      else if (working && SessionAction == "typing") { ty = 2.0; }
      else if (working && SessionAction == "pondering") { tx = -1.8; ty = -2.2; }
      else if (EyeFollow && eye.HasValue) {
        double dx = PetSense.CursorX - eye.Value.X, dy = PetSense.CursorY - eye.Value.Y;
        double d = Math.Sqrt(dx * dx + dy * dy) + 60.0 * s;
        tx = dx / d * 3.0; ty = dy / d * 2.4;
      }
      if (flip) tx = -tx;
      _eyeOx += (tx - _eyeOx) * 0.35; _eyeOy += (ty - _eyeOy) * 0.35;
      System.Windows.Controls.Canvas.SetLeft(LeftEyeGroup, 40.5 + _eyeOx);
      System.Windows.Controls.Canvas.SetLeft(RightEyeGroup, 68.5 + _eyeOx);
      System.Windows.Controls.Canvas.SetTop(LeftEyeGroup, 40.5 + _eyeOy);
      System.Windows.Controls.Canvas.SetTop(RightEyeGroup, 40.5 + _eyeOy);

      // Session acting
      if (working) {
        if (SessionAction == "typing") { LeftPaw.Y = Math.Sin(t * 10.0) * 3.0; RightPaw.Y = -Math.Sin(t * 10.0) * 3.0; }
        else if (SessionAction == "delegating") { LeftEar.Angle = -8 * Math.Sin(t * 4.0); RightEar.Angle = 8 * Math.Sin(t * 4.0); }
        else if (SessionAction == "pondering") { LeftEar.Angle = -12; }
      } else if (eff == "waiting" && Session) {
        RightPaw.Y = -8 - Math.Abs(Math.Sin(t * 5.0)) * 5;
      } else if (eff == "error" && Session) {
        LeftPaw.Y = -24 + Math.Sin(t * 6.0) * 3;
      }

      // Typing along with the user
      if (Typing && TypingLevel > 0 && (eff == "idle" || (eff == "working" && !working))) {
        double amp = TypingLevel >= 2 ? 2.8 : 1.5, spd = TypingLevel >= 2 ? 9.0 : 5.0;
        LeftPaw.Y = Math.Sin(t * spd) * amp; RightPaw.Y = -Math.Sin(t * spd) * amp;
      }

      // System state
      if (SystemSense) {
        if (CpuHot) Show(Sweat, true);
        if (LowBattery) { LeftEar.Angle = -26; RightEar.Angle = 26; }
      }

      // Focus glasses
      bool glassesOn = FocusApp && eff != "sleeping" && eff != "petted" && eff != "done" && eff != "error" && !sleepyQuiet;
      Show(Glasses, glassesOn);

      // Quota as hunger
      double targetW = 74.0;
      if (Hunger && !double.IsNaN(Satiety)) targetW = 64.0 + 18.0 * (Satiety / 100.0);
      if (Math.Abs(targetW - _bodyW) > 0.05) {
        _bodyW += (targetW - _bodyW) * 0.08;
        Body.Width = _bodyW;
        System.Windows.Controls.Canvas.SetLeft(Body, 60.0 - _bodyW / 2.0);
        double bw = 58.0 * (_bodyW / 74.0);
        Belly.Width = bw;
        System.Windows.Controls.Canvas.SetLeft(Belly, 60.0 - bw / 2.0);
      }

      // Yawn
      bool yawning = now < YawnUntil && (eff == "idle" || eff == "sleeping" || eff == "hungry");
      Show(YawnMouth, yawning); Show(SmileMouth, !yawning);
      if (yawning) { LeftEyeScale.ScaleY = 0.25; RightEyeScale.ScaleY = 0.25; CatScale.ScaleY *= 1.05; }

      // Fullscreen app in front: doze
      if (sleepyQuiet) { LeftEyeScale.ScaleY = 0.12; RightEyeScale.ScaleY = 0.12; Show(Zzz, true); }

      // Roaming poses
      if (RoamActive) {
        if (IsDragging) {
          CatScale.ScaleY *= 1.08; CatScale.ScaleX *= 0.94;
          LeftPaw.Y = 3; RightPaw.Y = 3; LeftEar.Angle = -18; RightEar.Angle = 18;
        } else if (roamMode == PetRoam.Falling) {
          if (PetRoam.Vy > 0) {
            LeftEar.Angle = -24; RightEar.Angle = 24;
            LeftEyeScale.ScaleY = 1.25; RightEyeScale.ScaleY = 1.25;
            LeftPaw.Y = -6; RightPaw.Y = -6;
          } else { CatScale.ScaleY *= 1.06; CatScale.ScaleX *= 0.96; }
        } else if (roamMode == PetRoam.Walking) {
          LeftPaw.Y = Math.Sin(t * 7.0) * 3.0; RightPaw.Y = -Math.Sin(t * 7.0) * 3.0;
        } else if (perch) {
          // Flattened on its belly, paws dangling over the edge, sleepy half-closed eyes
          CatScale.ScaleY *= 0.84; CatScale.ScaleX *= 1.1;
          LeftPaw.Y = 10 + Math.Sin(t * 1.2) * 1.2; RightPaw.Y = 10 - Math.Sin(t * 1.2) * 1.2;
          LeftEar.Angle = -14; RightEar.Angle = 14;
          if (LeftEyeScale.ScaleY > 0.5) { LeftEyeScale.ScaleY = 0.5; RightEyeScale.ScaleY = 0.5; }
        }
      }

      // Short-lived reactions
      if (now < _dizzyUntil) { Show(LeftEyeGroup, false); Show(RightEyeGroup, false); Show(LeftEyeX, true); Show(RightEyeX, true); }
      if (now < _startledUntil) { LeftEyeScale.ScaleY = 1.3; RightEyeScale.ScaleY = 1.3; LeftEar.Angle = 10; RightEar.Angle = -10; }
      if (now < EatUntil) { LeftEyeScale.ScaleY = 0.3; RightEyeScale.ScaleY = 0.3; }
      if (now < DragOverUntil) { LeftEyeScale.ScaleY = 1.25; RightEyeScale.ScaleY = 1.25; }
    }

    // Whole-body motion; custom pets get it only when they have no frames of their own for the moment
    bool bodyFx = vector || customKey.Length == 0 || customKey == "idle" || customKey == PetState;
    if (bodyFx) {
      if (RoamActive && now < _landSquashUntil) { CatScale.ScaleX *= 1.14; CatScale.ScaleY *= 0.86; }
      if (now < _startledUntil && !RoamActive) FloatT.Y = -7.0 * ((_startledUntil - now).TotalMilliseconds / 650.0);
      if (now < EatUntil) CatScale.ScaleY *= 1.0 + 0.035 * Math.Sin(t * 12.0);
      if (now < DragOverUntil) { CatScale.ScaleX *= 1.05; CatScale.ScaleY *= 1.05; }
    }
    if (RoamActive) {
      if (roamMode == PetRoam.Walking && bodyFx) FloatT.Y = -Math.Abs(Math.Sin(t * 7.0)) * 1.5;
      else if (eff == "done") FloatT.Y = Math.Min(0.0, FloatT.Y);
      else FloatT.Y = 0;
    }

    if (flip) CatScale.ScaleX = -CatScale.ScaleX;

    if (icon.Length > 0 && !sleepyQuiet) {
      if (Icon.Text != icon) Icon.Text = icon;
      Show(Icon, true);
      IconFlip.ScaleX = flip ? -1 : 1;
      IconRot.Angle = spin ? (t * 180.0) % 360.0 : 0;
      IconShift.Y = Math.Sin(t * 2.0) * 1.5;
    } else {
      Show(Icon, false);
    }
  }

  // ============================================================== custom frames + transitions
  Dictionary<string, System.Windows.Media.ImageSource[]> _frames = new Dictionary<string, System.Windows.Media.ImageSource[]>(StringComparer.OrdinalIgnoreCase);
  Dictionary<string, double> _fps = new Dictionary<string, double>(StringComparer.OrdinalIgnoreCase);
  public double CustomIdleFps = 7;
  public int CustomCount { get { return _frames.Count; } }
  string _loopKey = "", _targetKey = "";
  string _clipKey = "", _clipThen = ""; bool _clipLoop; int _clipIndex; DateTime _clipNext; double _clipInterval;
  System.Windows.Media.ImageSource[] _clip;
  List<string> _cand = new List<string>();

  public void ClearCustom() { _frames.Clear(); _fps.Clear(); _loopKey = ""; _targetKey = ""; _clip = null; AppliedKey = ""; }
  public void AddCustom(string key, System.Collections.IList frames, double fps) {
    if (frames == null || frames.Count == 0) return;
    var list = new List<System.Windows.Media.ImageSource>();
    foreach (object o in frames) {
      var img = o as System.Windows.Media.ImageSource;
      if (img != null) list.Add(img);
    }
    if (list.Count == 0) return;          // never register an action that would draw nothing
    _frames[key] = list.ToArray();
    _fps[key] = fps > 0 ? fps : CustomIdleFps;
  }
  public bool HasCustom(string key) { return key != null && _frames.ContainsKey(key); }

  void StartClip(string key, bool loop, string then) {
    System.Windows.Media.ImageSource[] fr;
    if (!_frames.TryGetValue(key, out fr) || fr.Length == 0) return;
    double fps; if (!_fps.TryGetValue(key, out fps)) fps = CustomIdleFps;
    _clip = fr; _clipKey = key; _clipLoop = loop; _clipThen = then; _clipIndex = 0;
    _clipInterval = Math.Max(40.0, 1000.0 / Math.Max(0.5, fps));
    _clipNext = DateTime.UtcNow.AddMilliseconds(_clipInterval);
    CustomImage.Source = fr[0];
    AppliedKey = key;
  }
  string FindTransition(string from, string to) {
    string k = from + "-to-" + to; if (_frames.ContainsKey(k)) return k;
    k = "to-" + to; if (_frames.ContainsKey(k)) return k;
    k = "from-" + from; if (_frames.ContainsKey(k)) return k;
    return "";
  }
  void SetAction(string key) {
    if (key == _targetKey) return;
    _targetKey = key;
    string from = _loopKey;
    string trans = (from.Length > 0 && from != key) ? FindTransition(from, key) : "";
    if (trans.Length > 0) StartClip(trans, false, key);
    else { _loopKey = key; StartClip(key, true, ""); }
  }
  void StepClip(DateTime now) {
    if (_clip == null || now < _clipNext) return;
    _clipNext = now.AddMilliseconds(_clipInterval);
    if (_clipIndex + 1 < _clip.Length) { _clipIndex++; CustomImage.Source = _clip[_clipIndex]; }
    else if (_clipLoop) { if (_clip.Length > 1) { _clipIndex = 0; CustomImage.Source = _clip[0]; } }
    else { _loopKey = _clipThen; StartClip(_clipThen, true, ""); }
  }

  void Candidates(DateTime now, int roamMode, string eff) {
    var c = _cand; c.Clear();
    if (now < DragOverUntil) c.Add("dragover");
    if (now < _dizzyUntil) c.Add("dizzy");
    if (now < _startledUntil) c.Add("startle");
    if (now < EatUntil) c.Add("eat");
    if (now < _landSquashUntil) c.Add("land");
    if (IsDragging) c.Add("drag");
    else if (roamMode == PetRoam.Standing && PetRoam.Perching) c.Add("perch");
    else if (roamMode == PetRoam.Falling) { if (PetRoam.Vy < 0) c.Add("jump"); c.Add("fall"); }
    else if (roamMode == PetRoam.Walking) {
      bool right = PetRoam.Facing > 0;
      c.Add(right ? "walk_right" : "walk_left");
      c.Add("walk");
      c.Add(right ? "walk_left!mirror" : "walk_right!mirror");
    }
    if (now < YawnUntil) c.Add("yawn");
    if (QuietFullscreen && !IsHovered) { c.Add("quiet"); c.Add("sleeping"); }
    if (eff == "petted") c.Add("petted");
    if (PetState == "working" && Session && SessionAction.Length > 0) c.Add("work_" + SessionAction);
    if (PetState.Length > 0 && PetState != "idle") c.Add(PetState);
    if (Typing && TypingLevel > 0) c.Add("typing");
    if (SystemSense && CpuHot) c.Add("hot");
    if (SystemSense && LowBattery) c.Add("lowbattery");
    if (FocusApp) c.Add("focus");
    c.Add("idle");
  }

  string UpdateCustom(DateTime now, int roamMode, string eff) {
    Candidates(now, roamMode, eff);
    string chosen = ""; bool mirror = false;
    foreach (string raw in _cand) {
      string k = raw; bool m = k.EndsWith("!mirror");
      if (m) k = k.Substring(0, k.Length - 7);
      if (_frames.ContainsKey(k)) { chosen = k; mirror = m; break; }
    }
    if (chosen.Length > 0) {
      if (CustomImage.Visibility != VIS) { CustomImage.Visibility = VIS; CatCanvas.Visibility = COL; }
      SetAction(chosen);
      StepClip(now);
      double flipX = mirror ? -1 : 1;
      if (CustomFacing != "none" && (chosen == "walk" || chosen == "fall" || chosen == "jump" || chosen == "drag")) {
        int dir = 0;
        if (roamMode == PetRoam.Walking) dir = PetRoam.Facing; else if (Math.Abs(PetRoam.Vx) > 1.0) dir = Math.Sign(PetRoam.Vx);
        if ((CustomFacing == "left" && dir > 0) || (CustomFacing == "right" && dir < 0)) flipX = -1;
      }
      if (CustomFlip.ScaleX != flipX) CustomFlip.ScaleX = flipX;
    } else if (CatCanvas.Visibility != VIS) {
      CatCanvas.Visibility = VIS; CustomImage.Visibility = COL;
      _targetKey = ""; _loopKey = "";
    }
    return chosen;
  }

  // ============================================================== click-through
  void ClickThroughStep() {
    if (SelfHwnd == IntPtr.Zero) return;
    bool ctrl = (GetAsyncKeyState(0x11) & 0x8000) != 0;
    bool menuOpen = Menu != null && Menu.IsOpen;
    bool want = ClickThrough && !ctrl && !IsDragging && !_dragActive && !menuOpen;
    if (want != _ctApplied) {
      int ex = GetWindowLong(SelfHwnd, -20);
      int next = want ? (ex | 0x20 | 0x80000) : (ex & ~0x20);
      if (next != ex) SetWindowLong(SelfHwnd, -20, next);
      _ctApplied = want;
    }
    bool over = false;
    if (want) {
      PetSense.RC r; PetSense.PT p;
      if (GetWindowRect(SelfHwnd, out r) && GetCursorPos(out p)) over = p.X >= r.Left && p.X < r.Right && p.Y >= r.Top && p.Y < r.Bottom;
    }
    double target = over ? 0.22 : (QuietFullscreen && !IsHovered ? 0.45 : 1.0);
    double cur = W.Opacity;
    if (Math.Abs(cur - target) > 0.01) W.Opacity = target < cur ? Math.Max(target, cur - 0.12) : Math.Min(target, cur + 0.2);
  }

  // ============================================================== network off the UI thread
  static System.Net.Http.HttpClient _http = MakeHttp();
  static System.Net.Http.HttpClient MakeHttp() { var h = new System.Net.Http.HttpClient(); h.Timeout = TimeSpan.FromSeconds(4); return h; }
  Thread _visThread;
  volatile bool _visStop;
  public void StartVisibilityPoll(int port) {
    if (_visThread != null) return;
    string url = "http://127.0.0.1:" + port + "/pet-visibility";
    var rx = new System.Text.RegularExpressions.Regex("\"hidden\"\\s*:\\s*(true|false)");
    int last = -1;
    _visThread = new Thread(delegate () {
      while (!_visStop) {
        try {
          string s = _http.GetStringAsync(url).Result;
          var m = rx.Match(s);
          if (m.Success) {
            int h = m.Groups[1].Value == "true" ? 1 : 0;
            if (h != last) {
              last = h;
              bool hidden = h == 1;
              W.Dispatcher.BeginInvoke(new Action(delegate { if (OnVisibility != null) { try { OnVisibility(hidden); } catch { } } }));
            }
          }
        } catch { }
        Thread.Sleep(80);
      }
    });
    _visThread.IsBackground = true;
    _visThread.Start();
  }
  public void Stop() {
    if (_motion != null) _motion.Stop(); _visStop = true; if (_timer != null) _timer.Stop(); }

  string _summary;
  int _fetching, _movingPost, _lastSentL = int.MinValue, _lastSentT = int.MinValue;
  double _lastMovePostMs;
  public void NotifyPanelToggled() { _lastMovePostMs = 0; }
  void MaybeSendRoamMoved(double l, double tp, double nowMs) {
    if (Port <= 0 || !RoamActive || IsDragging || _dragActive) return;
    int il = (int)Math.Round(l), it = (int)Math.Round(tp);
    if (il == _lastSentL && it == _lastSentT) return;
    if (nowMs - _lastMovePostMs < 500.0) return;
    if (Interlocked.CompareExchange(ref _movingPost, 1, 0) != 0) return;
    _lastSentL = il; _lastSentT = it; _lastMovePostMs = nowMs;
    int iw = (int)Math.Round(W.Width), ih = (int)Math.Round(W.Height);
    string url = "http://127.0.0.1:" + Port + "/pet-moved?x=" + il + "&y=" + it + "&w=" + iw + "&h=" + ih + "&snapEdge=none&autoHidden=false&roam=true";
    ThreadPool.QueueUserWorkItem(delegate {
      try { _http.GetStringAsync(url).GetAwaiter().GetResult(); } catch { }
      finally { Interlocked.Exchange(ref _movingPost, 0); }
    });
  }
  public void FetchSummary(string url) {
    if (Interlocked.CompareExchange(ref _fetching, 1, 0) != 0) return;
    ThreadPool.QueueUserWorkItem(delegate {
      try {
        string s = _http.GetStringAsync(url).Result;
        if (!string.IsNullOrEmpty(s)) {
          var cb = OnSummary;
          if (cb != null) {
            W.Dispatcher.BeginInvoke(System.Windows.Threading.DispatcherPriority.Normal, new Action(delegate {
              try { cb(s); } catch { }
            }));
          } else {
            lock (this) { _summary = s; }
          }
        }
      } catch { }
      finally { Interlocked.Exchange(ref _fetching, 0); }
    });
  }
  public string TakeSummary() { lock (this) { string s = _summary; _summary = null; return s; } }
}
"@
# END PET-DESK-CS
$script:petDeskOk = $false
try {
  $wpfRefs = @([System.Windows.Window].Assembly.Location, [System.Windows.UIElement].Assembly.Location,
    [System.Windows.Threading.Dispatcher].Assembly.Location, [System.Xaml.XamlReader].Assembly.Location,
    [System.Net.Http.HttpClient].Assembly.Location, "System.dll", "System.Core.dll")
  Add-Type -TypeDefinition $script:petDeskCs -ReferencedAssemblies $wpfRefs -ErrorAction Stop
  $script:petDeskOk = $true
} catch {}

# Zero-dependency in-memory PCM WAV synthesizer for lightweight pet sound packs.
$script:petAudioCs = @"
using System;
using System.IO;
using System.Media;
using System.Threading;

public static class PetAudio {
  private static readonly object _lock = new object();

  private static byte[] BuildWav(string pack, string kind, int volume) {
    const int sr = 22050;
    double gain = Math.Max(0.0, Math.Min(1.0, volume / 100.0)) * 0.32;
    double[] f1, f2, dur;
    int wave = 0; // 0 = sine, 1 = soft square, 2 = glide sine

    if (pack == "soft") {
      wave = 0;
      switch (kind) {
        case "waiting": f1 = new[] { 784.0, 587.3 }; f2 = f1; dur = new[] { 0.11, 0.14 }; break;
        case "done":    f1 = new[] { 523.3, 659.3, 784.0 }; f2 = f1; dur = new[] { 0.09, 0.09, 0.16 }; break;
        case "petted":  f1 = new[] { 587.3, 880.0 }; f2 = f1; dur = new[] { 0.07, 0.11 }; break;
        case "error":   f1 = new[] { 329.6, 261.6 }; f2 = f1; dur = new[] { 0.13, 0.18 }; break;
        case "allow":   f1 = new[] { 784.0 }; f2 = f1; dur = new[] { 0.08 }; break;
        case "deny":    f1 = new[] { 261.6 }; f2 = f1; dur = new[] { 0.10 }; break;
        default:        f1 = new[] { 659.3 }; f2 = f1; dur = new[] { 0.09 }; break;
      }
    } else if (pack == "meow") {
      wave = 2;
      switch (kind) {
        case "waiting": f1 = new[] { 540.0 }; f2 = new[] { 880.0 }; dur = new[] { 0.18 }; break;
        case "done":    f1 = new[] { 620.0, 740.0 }; f2 = new[] { 980.0, 1140.0 }; dur = new[] { 0.11, 0.15 }; break;
        case "petted":  f1 = new[] { 680.0, 900.0 }; f2 = new[] { 920.0, 760.0 }; dur = new[] { 0.09, 0.12 }; break;
        case "error":   f1 = new[] { 620.0 }; f2 = new[] { 330.0 }; dur = new[] { 0.22 }; break;
        case "allow":   f1 = new[] { 760.0 }; f2 = new[] { 1040.0 }; dur = new[] { 0.08 }; break;
        case "deny":    f1 = new[] { 420.0 }; f2 = new[] { 290.0 }; dur = new[] { 0.11 }; break;
        default:        f1 = new[] { 640.0 }; f2 = new[] { 860.0 }; dur = new[] { 0.12 }; break;
      }
    } else {
      // retro 8-bit chiptune
      wave = 1;
      switch (kind) {
        case "waiting": f1 = new[] { 659.3, 987.8 }; f2 = f1; dur = new[] { 0.09, 0.13 }; break;
        case "done":    f1 = new[] { 523.3, 659.3, 784.0, 1046.5 }; f2 = f1; dur = new[] { 0.07, 0.07, 0.07, 0.16 }; break;
        case "petted":  f1 = new[] { 784.0, 987.8 }; f2 = f1; dur = new[] { 0.06, 0.09 }; break;
        case "error":   f1 = new[] { 440.0, 311.1 }; f2 = f1; dur = new[] { 0.12, 0.18 }; break;
        case "allow":   f1 = new[] { 880.0 }; f2 = f1; dur = new[] { 0.07 }; break;
        case "deny":    f1 = new[] { 293.7 }; f2 = f1; dur = new[] { 0.10 }; break;
        default:        f1 = new[] { 659.3 }; f2 = f1; dur = new[] { 0.08 }; break;
      }
    }

    int totalSamples = 0;
    int gap = (int)(sr * 0.018);
    for (int i = 0; i < dur.Length; i++) totalSamples += (int)(sr * dur[i]) + gap;

    byte[] wav = new byte[44 + totalSamples * 2];
    using (var ms = new MemoryStream(wav))
    using (var bw = new BinaryWriter(ms)) {
      bw.Write(new[] { 'R', 'I', 'F', 'F' });
      bw.Write(36 + totalSamples * 2);
      bw.Write(new[] { 'W', 'A', 'V', 'E', 'f', 'm', 't', ' ' });
      bw.Write(16);
      bw.Write((short)1);
      bw.Write((short)1);
      bw.Write(sr);
      bw.Write(sr * 2);
      bw.Write((short)2);
      bw.Write((short)16);
      bw.Write(new[] { 'd', 'a', 't', 'a' });
      bw.Write(totalSamples * 2);

      for (int n = 0; n < dur.Length; n++) {
        int count = (int)(sr * dur[n]);
        double phase = 0.0;
        for (int i = 0; i < count; i++) {
          double t = (double)i / count;
          double freq = f1[n] + (f2[n] - f1[n]) * t;
          phase += 2.0 * Math.PI * freq / sr;
          double s = Math.Sin(phase);
          if (wave == 1) {
            // Softened square wave for pleasant chiptune tone
            s = (s >= 0 ? 0.65 : -0.65) + 0.35 * s;
          } else if (wave == 2) {
            s = 0.78 * s + 0.22 * Math.Sin(phase * 2.0);
          }
          double env = 1.0;
          if (t < 0.08) env = t / 0.08;
          else if (t > 0.65) env = (1.0 - t) / 0.35;
          short sample = (short)Math.Max(-32767, Math.Min(32767, s * env * gain * 32767.0));
          bw.Write(sample);
        }
        for (int g = 0; g < gap; g++) bw.Write((short)0);
      }
    }
    return wav;
  }

  public static void PlayAsync(string pack, string kind, int volume) {
    if (volume <= 0) return;
    ThreadPool.QueueUserWorkItem(_ => {
      try {
        byte[] wav = BuildWav(pack ?? "retro", kind ?? "waiting", volume);
        lock (_lock) {
          using (var ms = new MemoryStream(wav))
          using (var sp = new SoundPlayer(ms)) {
            sp.PlaySync();
          }
        }
      } catch { }
    });
  }
}
"@
$script:petAudioOk = $false
try {
  Add-Type -TypeDefinition $script:petAudioCs -ReferencedAssemblies @("System.dll") -ErrorAction Stop
  $script:petAudioOk = $true
} catch {}

# Shared dark menu look (pet context menu + file-drop menu). The MenuItem template carries its own
# submenu popup; without PART_Popup nested items (e.g. the DND submenu) never open.
$menuChromeXaml = @"
        <ContextMenu.Template>
          <ControlTemplate TargetType="ContextMenu">
            <Border Background="{TemplateBinding Background}" BorderBrush="{TemplateBinding BorderBrush}" BorderThickness="{TemplateBinding BorderThickness}" CornerRadius="10" Padding="{TemplateBinding Padding}">
              <StackPanel IsItemsHost="True" KeyboardNavigation.DirectionalNavigation="Cycle"/>
            </Border>
          </ControlTemplate>
        </ContextMenu.Template>
        <ContextMenu.Resources>
          <Style TargetType="MenuItem">
            <Setter Property="Foreground" Value="#F1F5F9"/>
            <Setter Property="FontSize" Value="12"/>
            <Setter Property="Padding" Value="10,7"/>
            <Setter Property="Cursor" Value="Hand"/>
            <Setter Property="Template">
              <Setter.Value>
                <ControlTemplate TargetType="MenuItem">
                  <Grid>
                    <Border x:Name="ItemBg" Background="Transparent" CornerRadius="6" Padding="{TemplateBinding Padding}">
                      <DockPanel>
                        <TextBlock x:Name="SubArrow" DockPanel.Dock="Right" Text="›" Margin="12,0,0,0" Foreground="#64748B" VerticalAlignment="Center" Visibility="Collapsed"/>
                        <ContentPresenter ContentSource="Header" VerticalAlignment="Center"/>
                      </DockPanel>
                    </Border>
                    <Popup x:Name="PART_Popup" Placement="Right" HorizontalOffset="2" AllowsTransparency="True" Focusable="False"
                           IsOpen="{Binding IsSubmenuOpen, RelativeSource={RelativeSource TemplatedParent}}" PopupAnimation="Fade">
                      <Border Background="#141923" BorderBrush="#334155" BorderThickness="1" CornerRadius="10" Padding="4">
                        <StackPanel IsItemsHost="True" KeyboardNavigation.DirectionalNavigation="Cycle"/>
                      </Border>
                    </Popup>
                  </Grid>
                  <ControlTemplate.Triggers>
                    <Trigger Property="HasItems" Value="True">
                      <Setter TargetName="SubArrow" Property="Visibility" Value="Visible"/>
                    </Trigger>
                    <Trigger Property="IsHighlighted" Value="True">
                      <Setter TargetName="ItemBg" Property="Background" Value="#1E293B"/>
                      <Setter Property="Foreground" Value="#38BDF8"/>
                    </Trigger>
                  </ControlTemplate.Triggers>
                </ControlTemplate>
              </Setter.Value>
            </Setter>
          </Style>
          <Style TargetType="Separator">
            <Setter Property="Margin" Value="6,4"/>
            <Setter Property="Height" Value="1"/>
            <Setter Property="Template">
              <Setter.Value>
                <ControlTemplate TargetType="Separator">
                  <Border Height="1" Background="#273244"/>
                </ControlTemplate>
              </Setter.Value>
            </Setter>
          </Style>
        </ContextMenu.Resources>
"@

$xaml = @"
<Window xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation"
        xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml"
        WindowStyle="None"
        AllowsTransparency="True"
        Background="Transparent"
        Topmost="True"
        ShowInTaskbar="False"
        ShowActivated="False"
        ResizeMode="NoResize"
        Width="280"
        Height="388">
  <Window.Resources>
    <ContextMenu x:Key="DropMenu" Background="#141923" BorderBrush="#334155" BorderThickness="1" Padding="4">
$menuChromeXaml
      <MenuItem x:Name="DropMenuTitle" Header="📦 收到文件" IsEnabled="False" Foreground="#94A3B8"/>
      <Separator/>
      <MenuItem x:Name="DropCopyPath" Header="📋 复制路径，切到 AI 会话粘贴"/>
      <MenuItem x:Name="DropClaudeHere" Header="🤖 在这里启动 Claude Code"/>
      <MenuItem x:Name="DropTerminalHere" Header="💻 在这里打开终端"/>
      <MenuItem x:Name="DropVsCode" Header="🆚 用 VS Code 打开"/>
      <MenuItem x:Name="DropReveal" Header="📂 在资源管理器中显示"/>
    </ContextMenu>
  </Window.Resources>
  <Grid Background="#01000000" Cursor="Hand" x:Name="RootGrid" AllowDrop="True">
    <Grid.ContextMenu>
      <ContextMenu x:Name="PetContextMenu" Background="#141923" BorderBrush="#334155" BorderThickness="1" Padding="4">
$menuChromeXaml
        <MenuItem x:Name="MenuJumpWaiting" Header="💬 跳到等待中的会话" Visibility="Collapsed"/>
        <MenuItem x:Name="MenuGrowthInfo" Header="🐾 已陪伴 1 天 · 今日摸头 0 次" IsEnabled="False" Foreground="#94A3B8"/>
        <MenuItem x:Name="MenuSatietyInfo" Header="🍖 饱腹度 --" IsEnabled="False" Foreground="#94A3B8" Visibility="Collapsed"/>
        <MenuItem x:Name="MenuDndInfo" Header="🌙 勿扰中" IsEnabled="False" Foreground="#FBBF24" Visibility="Collapsed"/>
        <Separator/>
        <MenuItem x:Name="MenuRoam" Header="🐾 桌面漫游（站到窗口上）"/>
        <MenuItem x:Name="MenuInteract" Header="🎮 桌面互动开关"/>
        <MenuItem x:Name="MenuPetSettings" Header="⚙️ 宠物设置 / 更换照片"/>
        <MenuItem Header="🌙 勿扰模式">
          <MenuItem x:Name="MenuDnd30m" Header="30 分钟"/>
          <MenuItem x:Name="MenuDnd60m" Header="1 小时"/>
          <MenuItem x:Name="MenuDndMorning" Header="直到明早 9 点"/>
          <MenuItem x:Name="MenuDndOff" Header="关闭勿扰"/>
        </MenuItem>
        <MenuItem x:Name="MenuClickThrough" Header="🫥 穿透模式（按住 Ctrl 可操作）"/>
        <MenuItem x:Name="MenuHidePet" Header="🙈 隐藏宠物 (Ctrl+Shift+P)"/>
        <MenuItem x:Name="MenuRestartPet" Header="🔄 重启桌面宠物"/>
        <MenuItem x:Name="MenuTogglePanel" Header="📊 打开用量统计面板"/>
        <MenuItem x:Name="MenuRefreshData" Header="↻ 立即刷新数据"/>
        <Separator/>
        <MenuItem x:Name="MenuQuitApp" Header="✕ 退出 CC Pet" Foreground="#FDA4AF"/>
      </ContextMenu>
    </Grid.ContextMenu>
    <StackPanel VerticalAlignment="Bottom" HorizontalAlignment="Center" Margin="0,0,0,6">
      <!-- Cleanup Hint Bubble -->
      <Border x:Name="CleanupBubble" Margin="0,0,0,4" CornerRadius="12" BorderThickness="1.4" Padding="10,6"
              MaxWidth="258" HorizontalAlignment="Center" Background="#F20F172A" BorderBrush="#CC10B981"
              Visibility="Collapsed" Cursor="Hand" ToolTip="点击打开磁盘清理（右键可关闭提醒）">
        <Border.Effect>
          <DropShadowEffect Color="#0F172A" BlurRadius="10" ShadowDepth="1" Opacity="0.6"/>
        </Border.Effect>
        <Border.ContextMenu>
          <ContextMenu Background="#1E293B" Foreground="#F1F5F9" BorderBrush="#334155">
            <MenuItem x:Name="MenuSnoozeCleanup" Header="24 小时内不再提醒"/>
          </ContextMenu>
        </Border.ContextMenu>
        <TextBlock x:Name="CleanupBubbleText" Text="" Foreground="#F1F5F9" FontSize="10.5" FontWeight="SemiBold"
                   TextWrapping="Wrap" TextAlignment="Center"/>
      </Border>

      <!-- Direct Permission Approval Bubble (Claude Code PermissionRequest hook) -->
      <Border x:Name="ApprovalBubble" Margin="0,0,0,5" CornerRadius="12" BorderThickness="1.5" Padding="11,8"
              MinWidth="216" MaxWidth="272" HorizontalAlignment="Center" Background="#F20F172A" BorderBrush="#CCF59E0B"
              Visibility="Collapsed">
        <Border.Effect>
          <DropShadowEffect Color="#F59E0B" BlurRadius="14" ShadowDepth="0" Opacity="0.38"/>
        </Border.Effect>
        <StackPanel>
          <Grid Margin="0,0,0,4">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <Border CornerRadius="5" BorderThickness="1" Padding="6,1.5" Margin="0,0,7,0"
                    Background="#48D97706" BorderBrush="#BBFBBF24" VerticalAlignment="Center">
              <StackPanel Orientation="Horizontal" VerticalAlignment="Center">
                <Ellipse Width="6" Height="6" Fill="#FBBF24" Margin="0,0,4.5,0" VerticalAlignment="Center"/>
                <TextBlock x:Name="ApprovalBadgeText" Text="Claude" Foreground="#FEF3C7" FontSize="10" FontWeight="Bold"/>
              </StackPanel>
            </Border>
            <TextBlock Grid.Column="1" VerticalAlignment="Center" Text="请求权限"
                       Foreground="#FBBF24" FontSize="10.5" FontWeight="SemiBold"/>
            <TextBlock x:Name="ApprovalQueueText" Grid.Column="2" VerticalAlignment="Center" Margin="6,0,0,0"
                       Text="" Foreground="#94A3B8" FontSize="9.5" FontWeight="SemiBold" Visibility="Collapsed"/>
          </Grid>
          <TextBlock x:Name="ApprovalSummaryText" Text="" Foreground="#F8FAFC" FontSize="10.5" FontWeight="SemiBold"
                     TextWrapping="Wrap" TextTrimming="CharacterEllipsis" MaxHeight="34"/>
          <TextBlock x:Name="ApprovalDetailText" Text="" Foreground="#94A3B8" FontSize="9.5" Margin="0,2,0,0"
                     TextWrapping="Wrap" TextTrimming="CharacterEllipsis" MaxHeight="28" Visibility="Collapsed"/>
          <UniformGrid Columns="3" Margin="0,7,0,0">
            <Button x:Name="BtnApproveAllow" Content="✓ 允许" Margin="0,0,4,0" Padding="4,4" FontSize="10.5" FontWeight="Bold"
                    Foreground="#FFFFFF" Background="#16A34A" BorderThickness="0" Cursor="Hand"/>
            <Button x:Name="BtnApproveDeny" Content="✕ 拒绝" Margin="2,0,2,0" Padding="4,4" FontSize="10.5" FontWeight="Bold"
                    Foreground="#FFFFFF" Background="#DC2626" BorderThickness="0" Cursor="Hand"/>
            <Button x:Name="BtnApproveDefer" Content="↗ 终端" Margin="4,0,0,0" Padding="4,4" FontSize="10.5" FontWeight="SemiBold"
                    Foreground="#E2E8F0" Background="#334155" BorderThickness="0" Cursor="Hand"/>
          </UniformGrid>
        </StackPanel>
      </Border>

      <!-- Preheat / Status / AI-Done Notice Bubble (styled to match QuotaCard / LiveConvCard) -->
      <Border x:Name="NoticeBubble" Margin="0,0,0,5" CornerRadius="12" BorderThickness="1.5" Padding="11,7"
              MinWidth="168" MaxWidth="260" HorizontalAlignment="Center" Background="#F20F172A" BorderBrush="#CC38BDF8"
              Visibility="Collapsed" Cursor="Hand" ToolTip="点击关闭">
        <Border.Effect>
          <DropShadowEffect x:Name="NoticeGlow" Color="#38BDF8" BlurRadius="14" ShadowDepth="0" Opacity="0.35"/>
        </Border.Effect>
        <StackPanel>
          <Grid x:Name="NoticeHeader" Visibility="Collapsed">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <Border x:Name="NoticeBadge" CornerRadius="5" BorderThickness="1" Padding="6,1.5"
                    Margin="0,0,7,0" Background="#482563EB" BorderBrush="#BB60A5FA" VerticalAlignment="Center">
              <StackPanel Orientation="Horizontal" VerticalAlignment="Center">
                <Ellipse x:Name="NoticeDot" Width="6" Height="6" Fill="#38BDF8" Margin="0,0,4.5,0" VerticalAlignment="Center"/>
                <TextBlock x:Name="NoticeBadgeText" Text="" Foreground="#E0F2FE" FontSize="10" FontWeight="Bold"/>
              </StackPanel>
            </Border>
            <TextBlock x:Name="NoticeStatusText" Grid.Column="1" VerticalAlignment="Center" Text="回答完成"
                       Foreground="#38BDF8" FontSize="10.5" FontWeight="SemiBold"/>
            <TextBlock x:Name="NoticeMetaText" Grid.Column="2" VerticalAlignment="Center" Margin="8,0,0,0"
                       Text="" Foreground="#94A3B8" FontSize="9.5" FontWeight="SemiBold" Visibility="Collapsed"/>
          </Grid>
          <TextBlock x:Name="NoticeText" Text="" Foreground="#F1F5F9" FontSize="10.5" FontWeight="SemiBold"
                     TextWrapping="Wrap" TextTrimming="CharacterEllipsis" MaxHeight="36" TextAlignment="Center"/>
          <TextBlock x:Name="NoticeDetailText" Text="" Foreground="#CBD5E1" FontSize="10" Margin="0,3,0,0"
                     TextWrapping="Wrap" TextTrimming="CharacterEllipsis" MaxHeight="42" Visibility="Collapsed"/>
        </StackPanel>
      </Border>

      <!-- Pet Visual Container -->
      <Grid x:Name="PetVisualContainer" Width="120" Height="106" HorizontalAlignment="Center" Background="#01000000">
        <Grid.RenderTransform>
          <TransformGroup>
            <ScaleTransform x:Name="CatScale" ScaleX="1" ScaleY="1" CenterX="60" CenterY="60"/>
            <TranslateTransform x:Name="FloatTransform" Y="0"/>
          </TransformGroup>
        </Grid.RenderTransform>

        <!-- Custom Image / Codex Spritesheet Frame -->
        <Image x:Name="CustomPetImage" Width="110" Height="104" Stretch="Uniform" VerticalAlignment="Bottom"
               Visibility="Collapsed" RenderOptions.BitmapScalingMode="HighQuality" RenderTransformOrigin="0.5,0.5">
          <Image.RenderTransform>
            <ScaleTransform x:Name="CustomFlip" ScaleX="1"/>
          </Image.RenderTransform>
        </Image>

        <!-- Claude Clawd Vector Mascot -->
        <Canvas Width="120" Height="106" x:Name="CatCanvas">

        <!-- Left Stubby Arm (reuses LeftEarRotate for droop/wave/startle) -->
        <Canvas x:Name="LeftEarGroup" Width="120" Height="106">
          <Canvas.RenderTransform>
            <RotateTransform x:Name="LeftEarRotate" Angle="0" CenterX="25" CenterY="55"/>
          </Canvas.RenderTransform>
          <Rectangle Canvas.Left="11" Canvas.Top="48" Width="16" Height="15" RadiusX="3" RadiusY="3"
                     Stroke="#5A2618" StrokeThickness="1.3">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#E28465" Offset="0"/>
                <GradientStop Color="#C96444" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
        </Canvas>

        <!-- Right Stubby Arm (reuses RightEarRotate for droop/wave/startle) -->
        <Canvas x:Name="RightEarGroup" Width="120" Height="106">
          <Canvas.RenderTransform>
            <RotateTransform x:Name="RightEarRotate" Angle="0" CenterX="95" CenterY="55"/>
          </Canvas.RenderTransform>
          <Rectangle Canvas.Left="93" Canvas.Top="48" Width="16" Height="15" RadiusX="3" RadiusY="3"
                     Stroke="#5A2618" StrokeThickness="1.3">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#E28465" Offset="0"/>
                <GradientStop Color="#C96444" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
        </Canvas>

        <!-- Four Stubby Pixel Legs (left pair + right pair) -->
        <Canvas x:Name="LeftPaw" Width="120" Height="106">
          <Canvas.RenderTransform>
            <TranslateTransform x:Name="LeftPawTrans" Y="0"/>
          </Canvas.RenderTransform>
          <Rectangle Canvas.Left="30" Canvas.Top="74" Width="10" Height="19" RadiusX="2.5" RadiusY="2.5"
                     Stroke="#5A2618" StrokeThickness="1.2">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#CC6848" Offset="0"/>
                <GradientStop Color="#B34F31" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
          <Rectangle Canvas.Left="43" Canvas.Top="74" Width="10" Height="19" RadiusX="2.5" RadiusY="2.5"
                     Stroke="#5A2618" StrokeThickness="1.2">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#CC6848" Offset="0"/>
                <GradientStop Color="#B34F31" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
        </Canvas>

        <Canvas x:Name="RightPaw" Width="120" Height="106">
          <Canvas.RenderTransform>
            <TranslateTransform x:Name="RightPawTrans" Y="0"/>
          </Canvas.RenderTransform>
          <Rectangle Canvas.Left="67" Canvas.Top="74" Width="10" Height="19" RadiusX="2.5" RadiusY="2.5"
                     Stroke="#5A2618" StrokeThickness="1.2">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#CC6848" Offset="0"/>
                <GradientStop Color="#B34F31" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
          <Rectangle Canvas.Left="80" Canvas.Top="74" Width="10" Height="19" RadiusX="2.5" RadiusY="2.5"
                     Stroke="#5A2618" StrokeThickness="1.2">
            <Rectangle.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
                <GradientStop Color="#CC6848" Offset="0"/>
                <GradientStop Color="#B34F31" Offset="1"/>
              </LinearGradientBrush>
            </Rectangle.Fill>
          </Rectangle>
        </Canvas>

        <!-- Main Blocky Terracotta Body -->
        <Rectangle x:Name="BodyEllipse" Canvas.Left="23" Canvas.Top="31" Width="74" Height="47"
                   RadiusX="6" RadiusY="6" Stroke="#5A2618" StrokeThickness="1.3">
          <Rectangle.Fill>
            <LinearGradientBrush StartPoint="0,0" EndPoint="0,1">
              <GradientStop Color="#E68C6E" Offset="0"/>
              <GradientStop Color="#D97757" Offset="0.45"/>
              <GradientStop Color="#C45D3D" Offset="1"/>
            </LinearGradientBrush>
          </Rectangle.Fill>
        </Rectangle>
        <!-- Top Pixel Highlight -->
        <Rectangle x:Name="BellyEllipse" Canvas.Left="31" Canvas.Top="35" Width="58" Height="5"
                   RadiusX="2.5" RadiusY="2.5" Fill="#F7C4B2" Opacity="0.48"/>

        <!-- Claude Sparkle Status Indicator (changes color with quota / waiting / error) -->
        <Path x:Name="ForeheadGem" Canvas.Left="53" Canvas.Top="13"
              Data="M 7,0 L 8.9,5.1 L 14,7 L 8.9,8.9 L 7,14 L 5.1,8.9 L 0,7 L 5.1,5.1 Z"
              Fill="#F59E0B" Stroke="#5A2618" StrokeThickness="0.9" StrokeLineJoin="Round"/>

        <!-- Classic Rectangular Pixel Eyes -->
        <Canvas x:Name="LeftEyeGroup" Canvas.Left="40.5" Canvas.Top="40.5" Width="11" Height="13">
          <Canvas.RenderTransform>
            <ScaleTransform x:Name="LeftEyeScale" ScaleX="1" ScaleY="1" CenterX="5.5" CenterY="6.5"/>
          </Canvas.RenderTransform>
          <Rectangle x:Name="LeftEye" Canvas.Left="1.5" Canvas.Top="0" Width="8" Height="13" RadiusX="2" RadiusY="2" Fill="#1E1410"/>
          <Rectangle Canvas.Left="3" Canvas.Top="2" Width="2.5" Height="2.5" RadiusX="0.6" RadiusY="0.6" Fill="#FFF7F2" Opacity="0.9"/>
        </Canvas>
        <TextBlock x:Name="LeftEyeX" Canvas.Left="39.5" Canvas.Top="35" Text="×" Foreground="#1E1410" FontSize="17" FontWeight="Bold" Visibility="Collapsed"/>

        <Canvas x:Name="RightEyeGroup" Canvas.Left="68.5" Canvas.Top="40.5" Width="11" Height="13">
          <Canvas.RenderTransform>
            <ScaleTransform x:Name="RightEyeScale" ScaleX="1" ScaleY="1" CenterX="5.5" CenterY="6.5"/>
          </Canvas.RenderTransform>
          <Rectangle x:Name="RightEye" Canvas.Left="1.5" Canvas.Top="0" Width="8" Height="13" RadiusX="2" RadiusY="2" Fill="#1E1410"/>
          <Rectangle Canvas.Left="3" Canvas.Top="2" Width="2.5" Height="2.5" RadiusX="0.6" RadiusY="0.6" Fill="#FFF7F2" Opacity="0.9"/>
        </Canvas>
        <TextBlock x:Name="RightEyeX" Canvas.Left="67.5" Canvas.Top="35" Text="×" Foreground="#1E1410" FontSize="17" FontWeight="Bold" Visibility="Collapsed"/>

        <!-- Soft Warm Blush -->
        <Rectangle Canvas.Left="32" Canvas.Top="55.5" Width="8.5" Height="4" RadiusX="2" RadiusY="2" Fill="#FFAD99" Opacity="0.72"/>
        <Rectangle Canvas.Left="79.5" Canvas.Top="55.5" Width="8.5" Height="4" RadiusX="2" RadiusY="2" Fill="#FFAD99" Opacity="0.72"/>

        <!-- Sweat Drop (worried mood) -->
        <Path x:Name="SweatDrop" Canvas.Left="86" Canvas.Top="33" Data="M 4,0 C 4,0 8,6 8,9 A 4,4 0 1 1 0,9 C 0,6 4,0 4,0 Z"
              Fill="#38BDF8" Stroke="#0284C7" StrokeThickness="1" Visibility="Collapsed"/>

        <!-- Focus glasses (coding / terminal in front) -->
        <Canvas x:Name="Glasses" Width="120" Height="106" Visibility="Collapsed" IsHitTestVisible="False">
          <Rectangle Canvas.Left="36.5" Canvas.Top="38.5" Width="19" Height="17" RadiusX="4" RadiusY="4" Stroke="#2D1610" StrokeThickness="1.3" Fill="#26FFF7ED"/>
          <Rectangle Canvas.Left="64.5" Canvas.Top="38.5" Width="19" Height="17" RadiusX="4" RadiusY="4" Stroke="#2D1610" StrokeThickness="1.3" Fill="#26FFF7ED"/>
          <Line X1="55.5" Y1="46" X2="64.5" Y2="46" Stroke="#2D1610" StrokeThickness="1.3"/>
        </Canvas>

        <!-- Minimal Smile & Yawn -->
        <Path x:Name="SmileMouth" Stroke="#2D1610" StrokeThickness="1.4" StrokeStartLineCap="Round" StrokeEndLineCap="Round"
              Data="M 56,60 Q 60,63 64,60"/>
        <Ellipse x:Name="YawnMouth" Canvas.Left="56.5" Canvas.Top="58" Width="7" Height="6.5" Fill="#6B2118" Stroke="#5A2618" StrokeThickness="1.0" Visibility="Collapsed"/>

        <!-- State Overlays -->
        <Border x:Name="WaitBadge" Canvas.Left="51" Canvas.Top="-2" Width="18" Height="18" CornerRadius="9"
                Background="#F59E0B" BorderBrush="#FEF3C7" BorderThickness="1.5" Visibility="Collapsed">
          <TextBlock Text="!" Foreground="#0F172A" FontSize="12" FontWeight="ExtraBold" HorizontalAlignment="Center" VerticalAlignment="Center"/>
        </Border>
        <TextBlock x:Name="SleepZzz" Canvas.Left="82" Canvas.Top="6" Text="Zzz" Foreground="#FDE68A" FontSize="12" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="Sparkles" Canvas.Left="16" Canvas.Top="4" Text="✦      ✧" Foreground="#FDE047" FontSize="13" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="PettedHearts" Canvas.Left="36" Canvas.Top="0" Text="♥   ♥" Foreground="#FB7185" FontSize="14" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="EmptyBowl" Canvas.Left="52" Canvas.Top="86" Text="🥣" FontSize="14" Visibility="Collapsed"/>
        <TextBlock x:Name="DndMoon" Canvas.Left="96" Canvas.Top="84" Text="🌙" FontSize="12" Visibility="Collapsed"/>
      </Canvas>

        <!-- Activity / mood icon (shown for both the vector cat and custom photos) -->
        <!-- WPF draws emoji as monochrome glyphs, so give them a light fill and a dark halo -->
        <TextBlock x:Name="ActionIcon" HorizontalAlignment="Right" VerticalAlignment="Top" Margin="0,4,-4,0"
                   Text="" FontSize="17" Foreground="#FDE68A" Visibility="Collapsed" IsHitTestVisible="False" RenderTransformOrigin="0.5,0.5">
          <TextBlock.Effect>
            <DropShadowEffect Color="#0F172A" BlurRadius="5" ShadowDepth="0" Opacity="0.95"/>
          </TextBlock.Effect>
          <TextBlock.RenderTransform>
            <TransformGroup>
              <ScaleTransform x:Name="ActionIconFlip" ScaleX="1"/>
              <RotateTransform x:Name="ActionIconRotate" Angle="0"/>
              <TranslateTransform x:Name="ActionIconShift" Y="0"/>
            </TransformGroup>
          </TextBlock.RenderTransform>
        </TextBlock>
      </Grid>

      <!-- Quota Pill -->
      <Border x:Name="QuotaPillBorder" Margin="0,-2,0,0" CornerRadius="12" BorderThickness="1.6" Padding="12,8"
              Width="260" Background="#F20F172A" BorderBrush="#CC38BDF8">
        <Border.Effect>
          <DropShadowEffect x:Name="QuotaGlow" Color="#38BDF8" BlurRadius="14" ShadowDepth="0" Opacity="0.45"/>
        </Border.Effect>
        <StackPanel>
          <Grid Margin="0,0,0,6">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <Border x:Name="QuotaAppBadge" HorizontalAlignment="Left" CornerRadius="5" BorderThickness="1"
                    Padding="6,1.5" Background="#402563EB" BorderBrush="#AA60A5FA">
              <StackPanel Orientation="Horizontal" VerticalAlignment="Center">
                <Ellipse x:Name="StatusDot" Width="7" Height="7" Fill="#38BDF8" Margin="0,0,5,0"/>
                <TextBlock x:Name="AppLabel" Text="CC Switch" Foreground="#E0F2FE" FontSize="11" FontWeight="Bold"/>
              </StackPanel>
            </Border>
            <TextBlock x:Name="LatencyText" Grid.Column="1" VerticalAlignment="Center" Text="首字 --" Foreground="#CBD5E1" FontSize="10.5"/>
          </Grid>

          <!-- 5h Window (collapsed when the plan has no 5h limit, e.g. Codex weekly-only) -->
          <Grid x:Name="Quota5hRow" Margin="0,0,0,3">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <TextBlock x:Name="PrimaryText" Text="5h --" Foreground="#38BDF8" FontSize="11" FontWeight="Bold"/>
            <TextBlock x:Name="PrimaryResetText" Grid.Column="1" HorizontalAlignment="Right" Margin="6,0,5,0"
                       VerticalAlignment="Center" Text="" Foreground="#94A3B8" FontSize="9.5" TextTrimming="CharacterEllipsis"/>
            <TextBlock x:Name="PrimaryPaceText" Grid.Column="2" VerticalAlignment="Center" Text="" Foreground="#94A3B8" FontSize="9.5" FontWeight="SemiBold"/>
          </Grid>
          <Grid x:Name="Quota5hBarRow" Width="232" Height="5.5" HorizontalAlignment="Left" Margin="0,0,0,6" ClipToBounds="True">
            <Border CornerRadius="2.75" Background="#2E94A3B8"/>
            <Border x:Name="Bar5hTimeFill" HorizontalAlignment="Left" Width="0" Height="5.5" CornerRadius="2.75" Background="#36E2E8F0"/>
            <Border x:Name="Bar5hUsedFill" HorizontalAlignment="Left" Width="0" Height="5.5" CornerRadius="2.75" Background="#38BDF8"/>
            <Border x:Name="Bar5hOvershootFill" HorizontalAlignment="Left" Width="0" Height="5.5" CornerRadius="0,2.75,2.75,0" Background="#EA580C" Visibility="Collapsed"/>
            <Border x:Name="Bar5hTimeTick" HorizontalAlignment="Left" Width="1.5" Height="5.5" Background="#F1F5F9" Opacity="0.85" Visibility="Collapsed"/>
          </Grid>

          <!-- Weekly Window -->
          <Grid Margin="0,0,0,3">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <TextBlock x:Name="SecondaryText" Text="周 --" Foreground="#E2E8F0" FontSize="10.5" FontWeight="SemiBold"/>
            <TextBlock x:Name="WeeklyResetText" Grid.Column="1" HorizontalAlignment="Right" Margin="6,0,5,0"
                       VerticalAlignment="Center" Text="" Foreground="#94A3B8" FontSize="9.5" TextTrimming="CharacterEllipsis"/>
            <TextBlock x:Name="WeeklyPaceText" Grid.Column="2" VerticalAlignment="Center" Text="" Foreground="#94A3B8" FontSize="9.5" FontWeight="SemiBold"/>
          </Grid>
          <Grid Width="232" Height="5" HorizontalAlignment="Left" ClipToBounds="True">
            <Border CornerRadius="2.5" Background="#2E94A3B8"/>
            <Border x:Name="BarWeekTimeFill" HorizontalAlignment="Left" Width="0" Height="5" CornerRadius="2.5" Background="#36E2E8F0"/>
            <Border x:Name="BarWeekUsedFill" HorizontalAlignment="Left" Width="0" Height="5" CornerRadius="2.5" Background="#38BDF8"/>
            <Border x:Name="BarWeekOvershootFill" HorizontalAlignment="Left" Width="0" Height="5" CornerRadius="0,2.5,2.5,0" Background="#EA580C" Visibility="Collapsed"/>
            <Border x:Name="BarWeekTimeTick" HorizontalAlignment="Left" Width="1.5" Height="5" Background="#F1F5F9" Opacity="0.85" Visibility="Collapsed"/>
          </Grid>
        </StackPanel>
      </Border>

      <!-- Live Conversation & Thinking Card -->
      <Border x:Name="LiveConvCard" Margin="0,6,0,0" CornerRadius="12" BorderThickness="1.6" Padding="12,8"
              Width="260" Background="#F20F172A" BorderBrush="#CC38BDF8"
              Cursor="Hand" ToolTip="点击跳转到对应应用窗口">
        <Border.Effect>
          <DropShadowEffect x:Name="ConvCardGlow" Color="#38BDF8" BlurRadius="14" ShadowDepth="0" Opacity="0.35"/>
        </Border.Effect>
        <StackPanel>
          <Grid>
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <Ellipse x:Name="ConvDot" Width="6.5" Height="6.5" Fill="#475569" VerticalAlignment="Center" Margin="0,0,6,0"/>
            <Border x:Name="ConvAppBadge" Grid.Column="1" CornerRadius="4" BorderThickness="1" Padding="5,1.5"
                    Margin="0,0,6,0" Background="#402563EB" BorderBrush="#AA60A5FA">
              <TextBlock x:Name="ConvApp" Text="Session" Foreground="#E0F2FE" FontSize="10" FontWeight="Bold"/>
            </Border>
            <Border x:Name="ConvAskBadge" Grid.Column="2" CornerRadius="4" BorderThickness="1" BorderBrush="#CCF59E0B"
                    Padding="5,1.5" Margin="0,0,6,0" Background="#55F59E0B" Visibility="Collapsed">
              <TextBlock Text="提问中" Foreground="#FEF3C7" FontSize="9.5" FontWeight="Bold"/>
            </Border>
            <TextBlock x:Name="ConvTitle" Grid.Column="3" VerticalAlignment="Center" Text="暂无进行中的对话" Foreground="#CBD5E1" FontSize="10.5" FontWeight="SemiBold" TextTrimming="CharacterEllipsis"/>
            <TextBlock x:Name="ConvContext" Grid.Column="4" VerticalAlignment="Center" Margin="6,0,0,0" Text="" Foreground="#94A3B8" FontSize="9.5" FontWeight="SemiBold" Visibility="Collapsed"/>
          </Grid>
          <TextBlock x:Name="ConvThinking" Margin="0,4,0,0" Text="等待会话活动…" Foreground="#CBD5E1" FontSize="10"
                     TextWrapping="Wrap" MaxHeight="42" TextTrimming="CharacterEllipsis"/>
          <TextBlock x:Name="ConvOptions" Margin="0,3,0,0" Text="" Foreground="#FDE68A" FontSize="9.5"
                     TextWrapping="Wrap" MaxHeight="36" TextTrimming="CharacterEllipsis" Visibility="Collapsed"/>
          <Grid x:Name="Conv2Row" Margin="0,5,0,0" Visibility="Collapsed" Cursor="Hand" ToolTip="点击跳转到对应应用窗口">
            <Grid.ColumnDefinitions>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="Auto"/>
              <ColumnDefinition Width="*"/>
              <ColumnDefinition Width="Auto"/>
            </Grid.ColumnDefinitions>
            <Ellipse x:Name="Conv2Dot" Width="5.5" Height="5.5" Fill="#475569" VerticalAlignment="Center" Margin="0,0,5,0"/>
            <Border x:Name="Conv2AppBadge" Grid.Column="1" CornerRadius="3" BorderThickness="1" Padding="4,1"
                    Margin="0,0,5,0" Background="#352563EB" BorderBrush="#8860A5FA">
              <TextBlock x:Name="Conv2App" Text="" Foreground="#E0F2FE" FontSize="8.5" FontWeight="Bold"/>
            </Border>
            <TextBlock x:Name="Conv2Text" Grid.Column="2" VerticalAlignment="Center" Text="" Foreground="#E2E8F0" FontSize="9" TextTrimming="CharacterEllipsis"/>
            <TextBlock x:Name="Conv2Context" Grid.Column="3" VerticalAlignment="Center" Margin="6,0,0,0" Text="" Foreground="#94A3B8" FontSize="8.5" Visibility="Collapsed"/>
          </Grid>
        </StackPanel>
      </Border>
    </StackPanel>
  </Grid>
</Window>
"@

$reader = New-Object System.Xml.XmlNodeReader ([xml]$xaml)
$window = [Windows.Markup.XamlReader]::Load($reader)

$workArea = [System.Windows.SystemParameters]::WorkArea
$window.Left = $workArea.Right - $window.Width - 28
$window.Top = $workArea.Bottom - $window.Height - 20

$rootGrid = $window.FindName("RootGrid")
$catCanvas = $window.FindName("CatCanvas")
$customPetImage = $window.FindName("CustomPetImage")
$floatTransform = $window.FindName("FloatTransform")
$quotaPillBorder = $window.FindName("QuotaPillBorder")
$quotaGlow = $window.FindName("QuotaGlow")
$quotaAppBadge = $window.FindName("QuotaAppBadge")
$appLabel = $window.FindName("AppLabel")
$primaryText = $window.FindName("PrimaryText")
$primaryResetText = $window.FindName("PrimaryResetText")
$primaryPaceText = $window.FindName("PrimaryPaceText")
$secondaryText = $window.FindName("SecondaryText")
$weeklyResetText = $window.FindName("WeeklyResetText")
$weeklyPaceText = $window.FindName("WeeklyPaceText")
$latencyText = $window.FindName("LatencyText")
$quota5hRow = $window.FindName("Quota5hRow")
$quota5hBarRow = $window.FindName("Quota5hBarRow")
$bar5hTimeFill = $window.FindName("Bar5hTimeFill")
$bar5hUsedFill = $window.FindName("Bar5hUsedFill")
$bar5hOvershootFill = $window.FindName("Bar5hOvershootFill")
$bar5hTimeTick = $window.FindName("Bar5hTimeTick")
$barWeekTimeFill = $window.FindName("BarWeekTimeFill")
$barWeekUsedFill = $window.FindName("BarWeekUsedFill")
$barWeekOvershootFill = $window.FindName("BarWeekOvershootFill")
$barWeekTimeTick = $window.FindName("BarWeekTimeTick")
$statusDot = $window.FindName("StatusDot")
$foreheadGem = $window.FindName("ForeheadGem")
$liveConvCard = $window.FindName("LiveConvCard")
$convCardGlow = $window.FindName("ConvCardGlow")
$convDot = $window.FindName("ConvDot")
$convAppBadge = $window.FindName("ConvAppBadge")
$convApp = $window.FindName("ConvApp")
$convAskBadge = $window.FindName("ConvAskBadge")
$convTitle = $window.FindName("ConvTitle")
$convContext = $window.FindName("ConvContext")
$convThinking = $window.FindName("ConvThinking")
$convOptions = $window.FindName("ConvOptions")
$conv2Row = $window.FindName("Conv2Row")
$conv2Dot = $window.FindName("Conv2Dot")
$conv2AppBadge = $window.FindName("Conv2AppBadge")
$conv2App = $window.FindName("Conv2App")
$conv2Text = $window.FindName("Conv2Text")
$conv2Context = $window.FindName("Conv2Context")
$noticeBubble = $window.FindName("NoticeBubble")
$approvalBubble = $window.FindName("ApprovalBubble")
$approvalBadgeText = $window.FindName("ApprovalBadgeText")
$approvalQueueText = $window.FindName("ApprovalQueueText")
$approvalSummaryText = $window.FindName("ApprovalSummaryText")
$approvalDetailText = $window.FindName("ApprovalDetailText")
$btnApproveAllow = $window.FindName("BtnApproveAllow")
$btnApproveDeny = $window.FindName("BtnApproveDeny")
$btnApproveDefer = $window.FindName("BtnApproveDefer")
$noticeGlow = $window.FindName("NoticeGlow")
$noticeHeader = $window.FindName("NoticeHeader")
$noticeBadge = $window.FindName("NoticeBadge")
$noticeDot = $window.FindName("NoticeDot")
$noticeBadgeText = $window.FindName("NoticeBadgeText")
$noticeStatusText = $window.FindName("NoticeStatusText")
$noticeMetaText = $window.FindName("NoticeMetaText")
$noticeText = $window.FindName("NoticeText")
$noticeDetailText = $window.FindName("NoticeDetailText")
$cleanupBubble = $window.FindName("CleanupBubble")
$cleanupBubbleText = $window.FindName("CleanupBubbleText")
$script:lastNoticeId = ""
$script:noticeTimer = $null
$script:noticeFadeTimer = $null
$script:conv1AppId = ""
$script:conv2AppId = ""
$script:conv1Entry = ""
$script:conv2Entry = ""
$script:currentQuotaHarness = ""
$script:currentConvHarness = ""
$script:isConvWaiting = $false

# Pet expression, interaction, DND & edge-snap state
$petVisualContainer = $window.FindName("PetVisualContainer")
$catScale = $window.FindName("CatScale")
$leftEarRotate = $window.FindName("LeftEarRotate")
$rightEarRotate = $window.FindName("RightEarRotate")
$leftEyeGroup = $window.FindName("LeftEyeGroup")
$rightEyeGroup = $window.FindName("RightEyeGroup")
$leftEyeScale = $window.FindName("LeftEyeScale")
$rightEyeScale = $window.FindName("RightEyeScale")
$leftEyeX = $window.FindName("LeftEyeX")
$rightEyeX = $window.FindName("RightEyeX")
$leftPawTrans = $window.FindName("LeftPawTrans")
$rightPawTrans = $window.FindName("RightPawTrans")
$sweatDrop = $window.FindName("SweatDrop")
$waitBadge = $window.FindName("WaitBadge")
$sleepZzz = $window.FindName("SleepZzz")
$sparkles = $window.FindName("Sparkles")
$pettedHearts = $window.FindName("PettedHearts")
$emptyBowl = $window.FindName("EmptyBowl")
$dndMoon = $window.FindName("DndMoon")
$quotaPillBorder = $window.FindName("QuotaPillBorder")
$menuJumpWaiting = $window.FindName("MenuJumpWaiting")
$menuGrowthInfo = $window.FindName("MenuGrowthInfo")
$menuDndInfo = $window.FindName("MenuDndInfo")

$script:petState = "idle"
$script:prevPetState = "idle"
$script:petMood = ""
$script:dndActive = $false
$script:soundEnabled = $false
$script:soundPack = "retro"
$script:soundVolume = 70
$script:soundOnWaiting = $true
$script:soundOnDone = $true
$script:soundOnPet = $true
$script:soundOnError = $true
$script:lastSoundAt = [DateTime]::MinValue
$script:speechSynth = $null
$script:speechInitTried = $false

function Play-PetSound([string]$kind) {
  if (-not $script:soundEnabled) { return }
  if ($script:dndActive -or $script:quietFullscreen) { return }
  $allowed = switch ($kind) {
    "waiting" { $script:soundOnWaiting }
    "allow"   { $script:soundOnWaiting }
    "deny"    { $script:soundOnWaiting }
    "done"    { $script:soundOnDone }
    "petted"  { $script:soundOnPet }
    "error"   { $script:soundOnError }
    default   { $true }
  }
  if (-not $allowed) { return }
  $now = [DateTime]::UtcNow
  if (($now - $script:lastSoundAt).TotalMilliseconds -lt 280) { return }
  $script:lastSoundAt = $now

  if ($script:soundPack -eq "voice") {
    try {
      if (-not $script:speechInitTried) {
        $script:speechInitTried = $true
        Add-Type -AssemblyName System.Speech -ErrorAction Stop
        $script:speechSynth = New-Object System.Speech.Synthesis.SpeechSynthesizer
      }
      if ($null -ne $script:speechSynth) {
        $script:speechSynth.Volume = [Math]::Max(0, [Math]::Min(100, [int]$script:soundVolume))
        $phrase = switch ($kind) {
          "waiting" { "等你确认" }
          "done"    { "任务完成" }
          "petted"  { "喵" }
          "error"   { "出错了" }
          "allow"   { "已允许" }
          "deny"    { "已拒绝" }
          default   { "" }
        }
        if ($phrase) {
          $script:speechSynth.SpeakAsyncCancelAll()
          $null = $script:speechSynth.SpeakAsync($phrase)
          return
        }
      }
    } catch {}
  }
  if ($script:petAudioOk) {
    [PetAudio]::PlayAsync($script:soundPack, $kind, [int]$script:soundVolume)
  }
}
$script:pettedUntil = [DateTime]::MinValue
$script:stretchUntil = [DateTime]::MinValue
$script:doneJumpUntil = [DateTime]::MinValue
$script:lastDoneId = ""
$script:doneClickAppId = ""
$script:doneClickEntry = ""
$script:lastDigestText = ""
$script:lastMilestoneShown = 0
$script:nextBlinkAt = [DateTime]::UtcNow.AddSeconds(5)
$script:blinkEndAt = [DateTime]::MinValue
$script:snapEdges = $true
$script:autoHideEnabled = $false
$script:doubleClickPet = $false
$script:snapEdge = "none"
$script:isAutoHidden = $false
$script:isHovered = $false
$script:savedNormalLeft = $null
$script:petGestureLastX = $null
$script:petGestureDir = 0
$script:petGestureTimes = New-Object System.Collections.Generic.List[DateTime]

function Focus-TargetApp([string]$appId, [string]$entrypoint = "") {
  if ([string]::IsNullOrWhiteSpace($appId)) { return }
  # Claude Code logs where it runs ("entrypoint"): the desktop app, the VS Code extension, or a terminal CLI.
  if ($appId -eq "claude" -and $entrypoint) {
    if ($entrypoint -eq "claude-desktop") { $appId = "claude-desktop" }
    elseif ($entrypoint -like "*vscode*") { $appId = "claude-vscode" }
  }
  $candidates = switch ($appId) {
    "agy"            { @("Antigravity") }
    "codex"          { @("ChatGPT", "WindowsTerminal", "Code", "pwsh", "powershell", "cmd") }
    "claude"         { @("WindowsTerminal", "Code", "Cursor", "pwsh", "powershell", "cmd", "Claude") }
    "claude-vscode"  { @("Code", "Cursor") }
    "claude-desktop" { @("Claude") }
    default          { @() }
  }
  foreach ($procName in $candidates) {
    try {
      # Skip our own process: the pet itself runs in powershell.exe and has a main window.
      $procs = Get-Process -Name $procName -ErrorAction SilentlyContinue | Where-Object { $_.MainWindowHandle -ne [IntPtr]::Zero -and $_.Id -ne $PID }
      foreach ($p in $procs) {
        $hwnd = $p.MainWindowHandle
        if ([Win32Focus]::IsIconic($hwnd)) {
          $null = [Win32Focus]::ShowWindowAsync($hwnd, 9)
        } else {
          $null = [Win32Focus]::ShowWindowAsync($hwnd, 5)
        }
        $null = [Win32Focus]::SetForegroundWindow($hwnd)
        return
      }
    } catch {}
  }
}

$liveConvCard.Add_MouseLeftButtonDown({
  param($s, $e)
  $e.Handled = $true
  Focus-TargetApp $script:conv1AppId $script:conv1Entry
})

$conv2Row.Add_MouseLeftButtonDown({
  param($s, $e)
  $e.Handled = $true
  Focus-TargetApp $script:conv2AppId $script:conv2Entry
})

$httpClient = New-Object System.Net.Http.HttpClient
$httpClient.Timeout = [TimeSpan]::FromSeconds(4)

$script:downPos = $null
$script:isDragging = $false
$script:lastMoveSentAt = [DateTime]::MinValue

function Send-PetMoved {
  $l = [int]$window.Left
  $t = [int]$window.Top
  $w = [int]$window.Width
  $h = [int]$window.Height
  $ah = if ($script:isAutoHidden) { "true" } else { "false" }
  try {
    $null = $httpClient.GetAsync("http://127.0.0.1:$Port/pet-moved?x=$l&y=$t&w=$w&h=$h&snapEdge=$($script:snapEdge)&autoHidden=$ah")
  } catch {}
}

function Get-CurrentWorkAreaDIPs {
  try {
    $src = [System.Windows.PresentationSource]::FromVisual($window)
    $sx = if ($null -ne $src -and $null -ne $src.CompositionTarget) { $src.CompositionTarget.TransformToDevice.M11 } else { 1.0 }
    $sy = if ($null -ne $src -and $null -ne $src.CompositionTarget) { $src.CompositionTarget.TransformToDevice.M22 } else { 1.0 }
    if ($sx -le 0) { $sx = 1.0 }
    if ($sy -le 0) { $sy = 1.0 }
    $cx = [int](($window.Left + $window.Width / 2.0) * $sx)
    $cy = [int](($window.Top + $window.Height / 2.0) * $sy)
    $scr = [System.Windows.Forms.Screen]::FromPoint([System.Drawing.Point]::new($cx, $cy))
    $wa = $scr.WorkingArea
    return @{
      Left = $wa.Left / $sx
      Top = $wa.Top / $sy
      Right = $wa.Right / $sx
      Bottom = $wa.Bottom / $sy
      Width = $wa.Width / $sx
      Height = $wa.Height / $sy
    }
  } catch {
    $wa = [System.Windows.SystemParameters]::WorkArea
    return @{ Left = $wa.Left; Top = $wa.Top; Right = $wa.Right; Bottom = $wa.Bottom; Width = $wa.Width; Height = $wa.Height }
  }
}

function Snap-ToNearestEdge {
  if (-not $script:snapEdges) {
    $script:snapEdge = "none"
    return
  }
  $wa = Get-CurrentWorkAreaDIPs
  $w = if ($window.ActualWidth -gt 0) { $window.ActualWidth } else { $window.Width }
  $h = if ($window.ActualHeight -gt 0) { $window.ActualHeight } else { $window.Height }
  $thr = 24.0
  $edge = "none"
  if ([Math]::Abs($window.Left - $wa.Left) -le $thr) {
    $window.Left = $wa.Left
    $edge = "left"
  } elseif ([Math]::Abs(($window.Left + $w) - $wa.Right) -le $thr) {
    $window.Left = $wa.Right - $w
    $edge = "right"
  }
  if ([Math]::Abs($window.Top - $wa.Top) -le $thr) {
    $window.Top = $wa.Top
    if ($edge -eq "none") { $edge = "top" }
  } elseif ([Math]::Abs(($window.Top + $h) - $wa.Bottom) -le $thr) {
    $window.Top = $wa.Bottom - $h
    if ($edge -eq "none") { $edge = "bottom" }
  }
  $script:snapEdge = $edge
}

# Cards collapse while edge-hidden, roaming the desktop, or keeping quiet over a fullscreen app.
$script:roamActive = $false
$script:quietFullscreen = $false
function Update-CardsVisibility {
  $hide = $script:isAutoHidden -or $script:roamActive -or $script:quietFullscreen
  $vis = if ($hide) { [System.Windows.Visibility]::Collapsed } else { [System.Windows.Visibility]::Visible }
  if ($quotaPillBorder.Visibility -ne $vis) { $quotaPillBorder.Visibility = $vis }
  if ($liveConvCard.Visibility -ne $vis) { $liveConvCard.Visibility = $vis }
}

function Set-AutoHideState([bool]$hide) {
  if ($script:roamActive) { $hide = $false }
  if ($hide -and ($script:snapEdge -ne "left" -and $script:snapEdge -ne "right")) {
    $hide = $false
  }
  if ($script:isAutoHidden -eq $hide) { return }
  $wa = Get-CurrentWorkAreaDIPs
  $w = if ($window.ActualWidth -gt 0) { $window.ActualWidth } else { $window.Width }
  $script:isAutoHidden = $hide
  Update-CardsVisibility
  if ($hide) {
    $script:savedNormalLeft = $window.Left
    if ($script:snapEdge -eq "left") {
      $window.Left = $wa.Left - ($w * 0.5) - 24
    } else {
      $window.Left = $wa.Right - ($w * 0.5) + 24
    }
  } else {
    if ($script:snapEdge -eq "left") {
      $window.Left = $wa.Left
    } elseif ($script:snapEdge -eq "right") {
      $window.Left = $wa.Right - $w
    } elseif ($null -ne $script:savedNormalLeft) {
      $window.Left = $script:savedNormalLeft
    }
  }
}

$script:hoverInTimer = New-Object System.Windows.Threading.DispatcherTimer
$script:hoverInTimer.Interval = [TimeSpan]::FromMilliseconds(300)
$script:hoverInTimer.Add_Tick({
  $script:hoverInTimer.Stop()
  if ($script:isHovered -and $script:isAutoHidden) {
    Set-AutoHideState $false
  }
})

$script:hoverOutTimer = New-Object System.Windows.Threading.DispatcherTimer
$script:hoverOutTimer.Interval = [TimeSpan]::FromMilliseconds(1000)
$script:hoverOutTimer.Add_Tick({
  $script:hoverOutTimer.Stop()
  if (-not $script:isHovered -and $script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right")) {
    $urgent = ($script:petState -eq "waiting" -or $script:petState -eq "error") -and (-not $script:dndActive)
    if (-not $urgent) {
      Set-AutoHideState $true
    }
  }
})

$rootGrid.Add_MouseEnter({
  $script:isHovered = $true
  if ($script:engine) { $script:engine.IsHovered = $true }
  $script:hoverOutTimer.Stop()
  if ($script:isAutoHidden) {
    $script:hoverInTimer.Start()
  }
})

$rootGrid.Add_MouseLeave({
  $script:isHovered = $false
  if ($script:engine) { $script:engine.IsHovered = $false }
  $script:hoverInTimer.Stop()
  if ($script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right")) {
    $script:hoverOutTimer.Start()
  }
})

$window.Add_LocationChanged({
  if (-not $script:isDragging -or $script:roamActive) { return }
  $now = [DateTime]::UtcNow
  if (($now - $script:lastMoveSentAt).TotalMilliseconds -ge 20) {
    $script:lastMoveSentAt = $now
    Send-PetMoved
  }
})

function Invoke-BridgeWithRect([string]$route) {
  if ($script:engine) { $script:engine.NotifyPanelToggled() }
  $l = [int]$window.Left
  $t = [int]$window.Top
  $w = [int]$window.Width
  $h = [int]$window.Height
  try {
    $null = $httpClient.GetAsync("http://127.0.0.1:$Port/$($route)?x=$l&y=$t&w=$w&h=$h")
  } catch {}
}

function Invoke-BridgeSimple([string]$route) {
  try {
    $null = $httpClient.GetAsync("http://127.0.0.1:$Port/$route")
  } catch {}
}

$script:isPetHidden = $false

function Set-PetVisibility([bool]$hidden) {
  if ($script:isPetHidden -eq $hidden) { return }
  $script:isPetHidden = $hidden
  Sync-Engine
  if ($hidden) {
    $window.Visibility = [System.Windows.Visibility]::Collapsed
  } else {
    $window.Visibility = [System.Windows.Visibility]::Visible
    $window.Topmost = $true
    Update-WaitingTray $false $null
    $null = $window.Dispatcher.BeginInvoke([Action]{ Update-PetSummary }, [System.Windows.Threading.DispatcherPriority]::Background)
  }
}

$menuJumpWaiting.Add_Click({
  Focus-TargetApp $script:conv1AppId $script:conv1Entry
  Invoke-BridgeSimple "pet-event?kind=waitingJump"
})
$window.FindName("MenuDnd30m").Add_Click({ Invoke-BridgeSimple "dnd?mode=30m"; Update-PetSummary })
$window.FindName("MenuDnd60m").Add_Click({ Invoke-BridgeSimple "dnd?mode=60m"; Update-PetSummary })
$window.FindName("MenuDndMorning").Add_Click({ Invoke-BridgeSimple "dnd?mode=morning"; Update-PetSummary })
$window.FindName("MenuDndOff").Add_Click({ Invoke-BridgeSimple "dnd?mode=off"; Update-PetSummary })
$window.FindName("MenuPetSettings").Add_Click({ Invoke-BridgeWithRect "open-pet-settings" })
$window.FindName("MenuHidePet").Add_Click({
  Set-PetVisibility $true
  Invoke-BridgeSimple "hide-pet"
})
$window.FindName("MenuRestartPet").Add_Click({ Invoke-BridgeSimple "restart-pet" })
$window.FindName("MenuTogglePanel").Add_Click({ Invoke-BridgeWithRect "toggle-panel" })
$window.FindName("MenuRefreshData").Add_Click({ Invoke-BridgeSimple "refresh-data" })
$window.FindName("MenuQuitApp").Add_Click({ Invoke-BridgeSimple "quit-app" })

function Trigger-Petted {
  $script:pettedUntil = [DateTime]::UtcNow.AddMilliseconds(1500)
  Sync-Engine
  Play-PetSound "petted"
  Invoke-BridgeSimple "pet-event?kind=petted"
}

$petVisualContainer.Add_MouseMove({
  param($s, $e)
  if ($script:isDragging) { return }
  $pos = $e.GetPosition($petVisualContainer)
  if ($pos.Y -gt 75) { return }
  if ($null -eq $script:petGestureLastX) {
    $script:petGestureLastX = $pos.X
    return
  }
  $dx = $pos.X - $script:petGestureLastX
  if ([Math]::Abs($dx) -lt 8) { return }
  $dir = if ($dx -gt 0) { 1 } else { -1 }
  $script:petGestureLastX = $pos.X
  if ($script:petGestureDir -ne 0 -and $dir -ne $script:petGestureDir) {
    $now = [DateTime]::UtcNow
    $script:petGestureTimes.Add($now)
    while ($script:petGestureTimes.Count -gt 0 -and ($now - $script:petGestureTimes[0]).TotalMilliseconds -gt 1500) {
      $script:petGestureTimes.RemoveAt(0)
    }
    if ($script:petGestureTimes.Count -ge 3) {
      $script:petGestureTimes.Clear()
      Trigger-Petted
    }
  }
  $script:petGestureDir = $dir
})

function Handle-PetSingleClick {
  if ($script:petState -eq "waiting" -and $script:conv1AppId) {
    Focus-TargetApp $script:conv1AppId $script:conv1Entry
    Invoke-BridgeSimple "pet-event?kind=waitingJump"
  } elseif ($script:petState -eq "error") {
    Invoke-BridgeWithRect "open-error"
  } else {
    Invoke-BridgeWithRect "toggle-panel"
  }
}

$script:clickDelayTimer = New-Object System.Windows.Threading.DispatcherTimer
$script:clickDelayTimer.Interval = [TimeSpan]::FromMilliseconds(260)
$script:clickDelayTimer.Add_Tick({
  $script:clickDelayTimer.Stop()
  Handle-PetSingleClick
})

function Handle-PetClickRelease {
  if ($script:doubleClickPet) {
    if ($script:clickDelayTimer.IsEnabled) {
      $script:clickDelayTimer.Stop()
      Trigger-Petted
    } else {
      $script:clickDelayTimer.Start()
    }
  } else {
    Handle-PetSingleClick
  }
}

$rootGrid.Add_MouseLeftButtonDown({
  param($s, $e)
  # Roaming: the engine drags the window itself and throws the pet on release (see PetEngine.BeginRoamDrag).
  if ($script:roamActive -and $script:engine -and $script:engine.BeginRoamDrag()) {
    $script:isDragging = $true
    $e.Handled = $true
    return
  }
  $script:downPos = [System.Windows.Point]::new($window.Left, $window.Top)
  $script:isDragging = $true
  if ($script:engine) { $script:engine.IsDragging = $true }
  try { $window.DragMove() } catch {}
  $script:isDragging = $false
  if ($script:engine) { $script:engine.IsDragging = $false }
  $dx = [Math]::Abs($window.Left - $script:downPos.X)
  $dy = [Math]::Abs($window.Top - $script:downPos.Y)
  if ($dx -lt 4 -and $dy -lt 4) {
    if ($script:doubleClickPet) {
      if ($script:clickDelayTimer.IsEnabled) {
        $script:clickDelayTimer.Stop()
        Trigger-Petted
      } else {
        $script:clickDelayTimer.Start()
      }
    } else {
      Handle-PetSingleClick
    }
  } elseif ($script:roamActive) {
    Send-PetMoved
  } else {
    Snap-ToNearestEdge
    Send-PetMoved
    if ($script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right") -and (-not $script:isHovered)) {
      $script:hoverOutTimer.Start()
    }
  }
})

# Per-frame work (state poses, interactions, custom frames, roaming, click-through) runs in the C#
# PetEngine: doing it in PowerShell cost ~16 ms of every 40 ms frame and made the pet stutter.
$script:engine = $null
if ($script:petDeskOk) {
  $script:engine = New-Object PetEngine
  $script:engine.Bind($window)
}

# Harness theme & color helpers
$brushConverter = New-Object System.Windows.Media.BrushConverter
$activeDotBrush = $brushConverter.ConvertFromString("#34D399")
$inactiveDotBrush = $brushConverter.ConvertFromString("#475569")
$warnBrush = $brushConverter.ConvertFromString("#F59E0B")
$warnTextBrush = $brushConverter.ConvertFromString("#FBBF24")
$activeTextBrush = $brushConverter.ConvertFromString("#F1F5F9")
$inactiveTextBrush = $brushConverter.ConvertFromString("#64748B")

function New-CardBgBrush([string]$cTop, [string]$cBot) {
  $lg = New-Object System.Windows.Media.LinearGradientBrush
  $lg.StartPoint = [System.Windows.Point]::new(0, 0)
  $lg.EndPoint = [System.Windows.Point]::new(1, 1)
  $lg.GradientStops.Add((New-Object System.Windows.Media.GradientStop([System.Windows.Media.ColorConverter]::ConvertFromString($cTop), 0.0)))
  $lg.GradientStops.Add((New-Object System.Windows.Media.GradientStop([System.Windows.Media.ColorConverter]::ConvertFromString($cBot), 1.0)))
  return $lg
}

function Get-HarnessStyle([string]$h) {
  switch ($h) {
    "agy" {
      return @{
        Accent = "#38BDF8"
        BadgeText = "#E0F2FE"
        BadgeBg = "#482563EB"
        BadgeBorder = "#BB60A5FA"
        CardBorder = "#CC38BDF8"
        CardBgTop = "#F20A244D"
        CardBgBot = "#F20A162E"
        Glow = "#38BDF8"
      }
    }
    { $_ -eq "claude" -or $_ -eq "claude-desktop" } {
      return @{
        Accent = "#FB923C"
        BadgeText = "#FFEDD5"
        BadgeBg = "#48EA580C"
        BadgeBorder = "#BBFDBA74"
        CardBorder = "#CCFB923C"
        CardBgTop = "#F23B1A06"
        CardBgBot = "#F21F1006"
        Glow = "#F97316"
      }
    }
    "codex" {
      return @{
        Accent = "#FFFFFF"
        BadgeText = "#FFFFFF"
        BadgeBg = "#38FFFFFF"
        BadgeBorder = "#CCFFFFFF"
        CardBorder = "#E6FFFFFF"
        CardBgTop = "#F2262A36"
        CardBgBot = "#F2161922"
        Glow = "#FFFFFF"
      }
    }
    "gemini" {
      return @{
        Accent = "#22D3EE"
        BadgeText = "#CFFAFE"
        BadgeBg = "#400891B2"
        BadgeBorder = "#AA22D3EE"
        CardBorder = "#BB06B6D4"
        CardBgTop = "#F2082936"
        CardBgBot = "#F20B1722"
        Glow = "#06B6D4"
      }
    }
    default {
      return @{
        Accent = "#38BDF8"
        BadgeText = "#E2E8F0"
        BadgeBg = "#3064748B"
        BadgeBorder = "#7794A3B8"
        CardBorder = "#7738BDF8"
        CardBgTop = "#F2111827"
        CardBgBot = "#F20F172A"
        Glow = "#38BDF8"
      }
    }
  }
}

$script:currentQuotaAccent = "#38BDF8"

function Apply-QuotaCardTheme([string]$h) {
  if ([string]::IsNullOrWhiteSpace($h)) { $h = "default" }
  if ($script:currentQuotaHarness -eq $h) { return }
  $script:currentQuotaHarness = $h
  $st = Get-HarnessStyle $h
  $script:currentQuotaAccent = $st.Accent

  $quotaPillBorder.Background = New-CardBgBrush $st.CardBgTop $st.CardBgBot
  $quotaPillBorder.BorderBrush = $brushConverter.ConvertFromString($st.CardBorder)
  $quotaGlow.Color = [System.Windows.Media.ColorConverter]::ConvertFromString($st.Glow)

  $quotaAppBadge.Background = $brushConverter.ConvertFromString($st.BadgeBg)
  $quotaAppBadge.BorderBrush = $brushConverter.ConvertFromString($st.BadgeBorder)
  $appLabel.Foreground = $brushConverter.ConvertFromString($st.BadgeText)
  $primaryText.Foreground = $brushConverter.ConvertFromString($st.Accent)
}

function Apply-ConvCardTheme([string]$h) {
  if ([string]::IsNullOrWhiteSpace($h)) { $h = "default" }
  if ($script:currentConvHarness -eq $h) { return }
  $script:currentConvHarness = $h
  $st = Get-HarnessStyle $h

  $liveConvCard.Background = New-CardBgBrush $st.CardBgTop $st.CardBgBot
  $liveConvCard.BorderBrush = $brushConverter.ConvertFromString($st.CardBorder)
  $convCardGlow.Color = [System.Windows.Media.ColorConverter]::ConvertFromString($st.Glow)

  $convAppBadge.Background = $brushConverter.ConvertFromString($st.BadgeBg)
  $convAppBadge.BorderBrush = $brushConverter.ConvertFromString($st.BadgeBorder)
  $convApp.Foreground = $brushConverter.ConvertFromString($st.BadgeText)
}

Apply-QuotaCardTheme "default"
Apply-ConvCardTheme "default"

function Get-ForegroundHarness {
  try {
    $hwnd = [Win32Focus]::GetForegroundWindow()
    if ($hwnd -eq [IntPtr]::Zero) { return "" }
    [uint32]$procId = 0
    $null = [Win32Focus]::GetWindowThreadProcessId($hwnd, [ref]$procId)
    if ($procId -eq 0 -or $procId -eq $PID) { return "" }
    $p = Get-Process -Id $procId -ErrorAction SilentlyContinue
    if (-not $p) { return "" }
    $pname = ([string]$p.ProcessName).ToLowerInvariant()
    switch ($pname) {
      "antigravity" { return "agy" }
      "chatgpt"     { return "codex" }
      "codex"       { return "codex" }
      "claude"      { return "claude-desktop" }
      "windowsterminal" { }
      "pwsh"            { }
      "powershell"      { }
      "cmd"             { }
      "code"            { }
      "cursor"          { }
      default { return "" }
    }
    $title = ([string]$p.MainWindowTitle).ToLowerInvariant()
    if ($title -match "codex") { return "codex" }
    if ($title -match "claude") { return "claude" }
    if ($title -match "antigravity|\bagy\b") { return "agy" }
  } catch {}
  return ""
}

function Set-QuotaBarVisual {
  param(
    $q,
    [string]$fallbackText,
    [double]$totalWidth,
    $timeFill,
    $usedFill,
    $overshootFill,
    $timeTick,
    $mainTextBlock,
    $resetTextBlock,
    $paceTextBlock,
    [string]$accentHex,
    [double]$fallbackPct = 10
  )

  if ($null -eq $q) {
    $mainTextBlock.Text = $fallbackText
    $resetTextBlock.Text = ""
    $paceTextBlock.Text = ""
    $timeFill.Width = 0
    $usedFill.Width = [Math]::Round($totalWidth * ($fallbackPct / 100.0))
    $usedFill.Background = $brushConverter.ConvertFromString($accentHex)
    $overshootFill.Visibility = [System.Windows.Visibility]::Collapsed
    $timeTick.Visibility = [System.Windows.Visibility]::Collapsed
    return "normal"
  }

  $mainTextBlock.Text = [string]$q.displayText
  $resetTextBlock.Text = if ($q.resetText) { [string]$q.resetText } else { "" }
  $paceTextBlock.Text = if ($q.paceLabel) { [string]$q.paceLabel } else { "" }

  if ($null -eq $q.usedPercent) {
    $timeFill.Width = 0
    $usedFill.Width = [Math]::Round($totalWidth * ($fallbackPct / 100.0))
    $usedFill.Background = $brushConverter.ConvertFromString($accentHex)
    $overshootFill.Visibility = [System.Windows.Visibility]::Collapsed
    $timeTick.Visibility = [System.Windows.Visibility]::Collapsed
    $paceTextBlock.Foreground = $inactiveTextBrush
    return "normal"
  }

  $usedPct = [Math]::Min(100.0, [Math]::Max(0.0, [double]$q.usedPercent))
  $usedPx = if ($usedPct -gt 0) { [Math]::Max(4.0, [Math]::Round($totalWidth * ($usedPct / 100.0), 1)) } else { 0.0 }

  $hasTime = ($null -ne $q.timePercent)
  $timePx = 0.0
  if ($hasTime) {
    $tPct = [Math]::Min(100.0, [Math]::Max(0.0, [double]$q.timePercent))
    $timePx = [Math]::Round($totalWidth * ($tPct / 100.0), 1)
    $timeFill.Width = $timePx
    $tickLeft = [Math]::Min($totalWidth - 2.0, [Math]::Max(0.0, $timePx - 1.0))
    $timeTick.Margin = [System.Windows.Thickness]::new($tickLeft, 0, 0, 0)
    $timeTick.Visibility = [System.Windows.Visibility]::Visible
  } else {
    $timeFill.Width = 0
    $timeTick.Visibility = [System.Windows.Visibility]::Collapsed
  }

  $pace = if ($q.pace) { [string]$q.pace } else { "normal" }
  $baseColorHex = $accentHex
  $paceColorHex = "#CBD5E1"
  $overshootHex = $null

  if ($pace -eq "danger") {
    $baseColorHex = "#EF4444"
    $paceColorHex = "#FB7185"
    $overshootHex = "#DC2626"
  } elseif ($pace -eq "fast") {
    $baseColorHex = "#F59E0B"
    $paceColorHex = "#FBBF24"
    $overshootHex = "#EA580C"
  } elseif ($pace -eq "slow") {
    $rawHex = $accentHex.TrimStart('#')
    $baseColorHex = if ($accentHex -eq "#FFFFFF") { "#78CBD5E1" } elseif ($rawHex.Length -eq 6) { "#7A$rawHex" } else { $accentHex }
    $paceColorHex = "#7DD3FC"
  } else {
    $baseColorHex = $accentHex
    $paceColorHex = "#CBD5E1"
  }

  $usedFill.Width = $usedPx
  $usedFill.Background = $brushConverter.ConvertFromString($baseColorHex)
  $paceTextBlock.Foreground = $brushConverter.ConvertFromString($paceColorHex)

  if ($hasTime -and $overshootHex -and ($usedPx -gt ($timePx + 2.0))) {
    $overW = [Math]::Round($usedPx - $timePx, 1)
    $overshootFill.Margin = [System.Windows.Thickness]::new($timePx, 0, 0, 0)
    $overshootFill.Width = $overW
    $overshootFill.Background = $brushConverter.ConvertFromString($overshootHex)
    $overshootFill.Visibility = [System.Windows.Visibility]::Visible
  } else {
    $overshootFill.Visibility = [System.Windows.Visibility]::Collapsed
  }

  return $pace
}

function Hide-NoticeBubble {
  if ($null -ne $script:noticeTimer) { $script:noticeTimer.Stop(); $script:noticeTimer = $null }
  if ($null -ne $script:noticeFadeTimer) { $script:noticeFadeTimer.Stop(); $script:noticeFadeTimer = $null }
  $noticeBubble.Visibility = [System.Windows.Visibility]::Collapsed
  $noticeBubble.Opacity = 1.0
  $script:waitBubbleShown = $false
}

$script:noticeAction = $null
function Apply-NoticeBubbleTheme([string]$h, [bool]$isWarn = $false) {
  if ($isWarn) {
    $noticeBubble.Background = New-CardBgBrush "#F23B1A06" "#F21F1006"
    $noticeBubble.BorderBrush = $brushConverter.ConvertFromString("#CCF59E0B")
    $noticeGlow.Color = [System.Windows.Media.ColorConverter]::ConvertFromString("#F59E0B")
    return
  }
  if ([string]::IsNullOrWhiteSpace($h)) {
    $h = if ($script:currentQuotaHarness) { $script:currentQuotaHarness } else { "default" }
  }
  $st = Get-HarnessStyle $h
  $noticeBubble.Background = New-CardBgBrush $st.CardBgTop $st.CardBgBot
  $noticeBubble.BorderBrush = $brushConverter.ConvertFromString($st.CardBorder)
  $noticeGlow.Color = [System.Windows.Media.ColorConverter]::ConvertFromString($st.Glow)
  $noticeBadge.Background = $brushConverter.ConvertFromString($st.BadgeBg)
  $noticeBadge.BorderBrush = $brushConverter.ConvertFromString($st.BadgeBorder)
  $noticeDot.Fill = $brushConverter.ConvertFromString($st.Accent)
  $noticeBadgeText.Foreground = $brushConverter.ConvertFromString($st.BadgeText)
  $noticeStatusText.Foreground = $brushConverter.ConvertFromString($st.Accent)
}

function Show-NoticeBubble(
  [string]$text,
  [scriptblock]$onClick = $null,
  [double]$seconds = 5.5,
  [string]$Harness = "",
  [string]$Badge = "",
  [string]$Status = "",
  [string]$Meta = "",
  [string]$Detail = ""
) {
  Hide-NoticeBubble
  $script:noticeAction = $onClick
  $noticeBubble.ToolTip = if ($null -ne $onClick) { "点击跳转到对应应用 · 右键关闭" } else { "点击关闭" }
  $isWarn = [string]::IsNullOrEmpty($Badge) -and $text.StartsWith("⚠️")
  Apply-NoticeBubbleTheme $Harness $isWarn

  if (-not [string]::IsNullOrWhiteSpace($Badge)) {
    $noticeHeader.Visibility = [System.Windows.Visibility]::Visible
    $noticeBadgeText.Text = $Badge
    $noticeStatusText.Text = if ([string]::IsNullOrWhiteSpace($Status)) { "回答完成" } else { $Status }
    if (-not [string]::IsNullOrWhiteSpace($Meta)) {
      $noticeMetaText.Text = $Meta
      $noticeMetaText.Visibility = [System.Windows.Visibility]::Visible
    } else {
      $noticeMetaText.Text = ""
      $noticeMetaText.Visibility = [System.Windows.Visibility]::Collapsed
    }
    $hasDetail = -not [string]::IsNullOrWhiteSpace($Detail)
    if (-not [string]::IsNullOrWhiteSpace($text)) {
      $noticeText.Text = $text
      $noticeText.Margin = [System.Windows.Thickness]::new(0, 5, 0, 0)
      $noticeText.TextAlignment = [System.Windows.TextAlignment]::Left
      # With a detail line underneath, the text is a title: brighter and bold.
      $noticeText.Foreground = $brushConverter.ConvertFromString($(if ($hasDetail) { "#F1F5F9" } else { "#CBD5E1" }))
      $noticeText.FontWeight = if ($hasDetail) { [System.Windows.FontWeights]::SemiBold } else { [System.Windows.FontWeights]::Normal }
      $noticeText.Visibility = [System.Windows.Visibility]::Visible
    } else {
      $noticeText.Text = ""
      $noticeText.Visibility = [System.Windows.Visibility]::Collapsed
    }
    if ($hasDetail) {
      $noticeDetailText.Text = $Detail
      $noticeDetailText.Margin = [System.Windows.Thickness]::new(0, $(if ($noticeText.Visibility -eq [System.Windows.Visibility]::Visible) { 3 } else { 5 }), 0, 0)
      $noticeDetailText.Visibility = [System.Windows.Visibility]::Visible
    } else {
      $noticeDetailText.Text = ""
      $noticeDetailText.Visibility = [System.Windows.Visibility]::Collapsed
    }
  } else {
    $noticeDetailText.Text = ""
    $noticeDetailText.Visibility = [System.Windows.Visibility]::Collapsed
    $noticeHeader.Visibility = [System.Windows.Visibility]::Collapsed
    $noticeText.Text = $text
    $noticeText.Margin = [System.Windows.Thickness]::new(0)
    $noticeText.TextAlignment = [System.Windows.TextAlignment]::Center
    $noticeText.Foreground = $brushConverter.ConvertFromString("#F1F5F9")
    $noticeText.FontWeight = [System.Windows.FontWeights]::SemiBold
    $noticeText.Visibility = [System.Windows.Visibility]::Visible
  }

  $noticeBubble.Opacity = 1.0
  $noticeBubble.Visibility = [System.Windows.Visibility]::Visible

  # seconds <= 0: stay up until the caller hides it or the user clicks it away.
  if ($seconds -le 0) { return }
  $t = New-Object System.Windows.Threading.DispatcherTimer
  $t.Interval = [TimeSpan]::FromSeconds($seconds)
  $t.Add_Tick({
    $script:noticeTimer.Stop()
    $script:noticeTimer = $null
    $script:noticeAction = $null
    $ft = New-Object System.Windows.Threading.DispatcherTimer
    $ft.Interval = [TimeSpan]::FromMilliseconds(40)
    $ft.Add_Tick({
      $nextOp = $noticeBubble.Opacity - 0.08
      if ($nextOp -le 0.05) {
        Hide-NoticeBubble
      } else {
        $noticeBubble.Opacity = $nextOp
      }
    })
    $script:noticeFadeTimer = $ft
    $ft.Start()
  })
  $script:noticeTimer = $t
  $t.Start()
}

$noticeBubble.Add_MouseLeftButtonDown({
  param($s, $e)
  $e.Handled = $true
  $act = $script:noticeAction
  $script:noticeAction = $null
  Hide-NoticeBubble
  if ($null -ne $act) { try { & $act } catch {} }
})
$noticeBubble.Add_MouseRightButtonUp({
  param($s, $e)
  $e.Handled = $true
  $script:noticeAction = $null
  Hide-NoticeBubble
})

# ---- Bubble while an agent waits for the person's answer ----
# Shown once per waiting episode (conversation + start of its waiting phase) and kept up until the
# wait ends; a click jumps to the conversation, a right-click dismisses it for this episode. Quiet
# times (do-not-disturb, pet hidden, fullscreen app) only postpone it: if the agent is still waiting
# afterwards, the bubble appears then.
$script:waitBubbleKey = ""
$script:waitBubbleShown = $false
$script:waitBubbleApp = ""
$script:waitBubbleEntry = ""
function Update-WaitingBubble($conv) {
  $waiting = ($null -ne $conv) -and [bool]$conv.isWaitingAnswer
  if (-not $waiting) {
    if ($script:waitBubbleShown) { Hide-NoticeBubble }
    $script:waitBubbleKey = ""
    return
  }
  $appId = [string]$conv.appId
  $key = "$appId|$([string]$conv.id)|$([string]$conv.phaseSince)"
  if ($key -eq $script:waitBubbleKey) { return }
  if ($script:dndActive -or $script:isPetHidden -or $script:quietFullscreen) { return }
  $script:waitBubbleKey = $key

  $label = if ($conv.appLabel -and ([string]$conv.appLabel).Trim()) {
    ([string]$conv.appLabel).Trim()
  } else {
    switch ($appId) {
      "agy"            { "Antigravity" }
      "codex"          { "Codex" }
      "claude"         { "Claude" }
      "claude-desktop" { "Claude Desktop" }
      default          { if ($appId) { $appId } else { "AI" } }
    }
  }
  $text = if ($conv.questionText -and ([string]$conv.questionText).Trim()) { [string]$conv.questionText } else { [string]$conv.title }
  $text = ($text -replace '\s+', ' ').Trim()
  if ([string]::IsNullOrEmpty($text) -or $text -eq "任务") { $text = "需要你确认一下" }
  if ($text.Length -gt 44) { $text = $text.Substring(0, 43) + "…" }

  $script:waitBubbleApp = $appId
  $script:waitBubbleEntry = [string]$conv.entrypoint
  $jump = {
    Focus-TargetApp $script:waitBubbleApp $script:waitBubbleEntry
    Invoke-BridgeSimple "pet-event?kind=waitingJump"
  }
  Show-NoticeBubble -text $text -onClick $jump -seconds 0 -Harness $appId -Badge $label -Status "等你确认"
  $noticeStatusText.Foreground = $brushConverter.ConvertFromString("#FBBF24")
  $script:waitBubbleShown = $true
  Play-PetSound "waiting"
}

# ---- Direct Allow / Deny Approval Bubble ----
$script:currentApprovalId = ""
$script:currentApprovalApp = "claude"
$script:lastApprovalSoundId = ""

function Send-ApprovalDecision([string]$decision) {
  $id = $script:currentApprovalId
  if ([string]::IsNullOrEmpty($id)) { return }
  $app = $script:currentApprovalApp
  $script:currentApprovalId = ""
  $approvalBubble.Visibility = [System.Windows.Visibility]::Collapsed
  if ($decision -eq "allow") { Play-PetSound "allow" }
  elseif ($decision -eq "deny") { Play-PetSound "deny" }
  $encId = [Uri]::EscapeDataString($id)
  Invoke-BridgeSimple "approval-decide?id=$encId&decision=$decision"
  if ($decision -eq "defer" -and $app) {
    Focus-TargetApp $app ""
  }
  Update-PetSummary
}

$btnApproveAllow.Add_Click({ Send-ApprovalDecision "allow" })
$btnApproveDeny.Add_Click({ Send-ApprovalDecision "deny" })
$btnApproveDefer.Add_Click({ Send-ApprovalDecision "defer" })

function Update-ApprovalBubble($approvals) {
  if ($null -eq $approvals -or $approvals.Count -eq 0) {
    $script:currentApprovalId = ""
    if ($approvalBubble.Visibility -ne [System.Windows.Visibility]::Collapsed) {
      $approvalBubble.Visibility = [System.Windows.Visibility]::Collapsed
    }
    return
  }
  if ($script:isPetHidden) {
    $approvalBubble.Visibility = [System.Windows.Visibility]::Collapsed
    return
  }
  $item = $approvals[0]
  $id = [string]$item.id
  $script:currentApprovalId = $id
  $script:currentApprovalApp = if ($item.appId) { [string]$item.appId } else { "claude" }
  $approvalBadgeText.Text = if ($item.appLabel) { [string]$item.appLabel } else { "Claude" }
  $approvalSummaryText.Text = if ($item.summary) { [string]$item.summary } else { "请求工具权限" }
  $det = if ($item.detail) { ([string]$item.detail).Trim() } else { "" }
  if ($det -and $det -ne $approvalSummaryText.Text) {
    $approvalDetailText.Text = $det
    $approvalDetailText.Visibility = [System.Windows.Visibility]::Visible
  } else {
    $approvalDetailText.Text = ""
    $approvalDetailText.Visibility = [System.Windows.Visibility]::Collapsed
  }
  if ($approvals.Count -gt 1) {
    $approvalQueueText.Text = "1/$($approvals.Count)"
    $approvalQueueText.Visibility = [System.Windows.Visibility]::Visible
  } else {
    $approvalQueueText.Text = ""
    $approvalQueueText.Visibility = [System.Windows.Visibility]::Collapsed
  }
  if ($script:waitBubbleShown) { Hide-NoticeBubble }
  $approvalBubble.Visibility = [System.Windows.Visibility]::Visible
  if ($id -ne $script:lastApprovalSoundId) {
    $script:lastApprovalSoundId = $id
    Play-PetSound "waiting"
  }
}

$cleanupBubble.Add_MouseLeftButtonDown({
  param($s, $e)
  $e.Handled = $true
  $cleanupBubble.Visibility = [System.Windows.Visibility]::Collapsed
  Invoke-BridgeWithRect "open-cleanup"
})

$window.FindName("MenuSnoozeCleanup").Add_Click({
  $cleanupBubble.Visibility = [System.Windows.Visibility]::Collapsed
  try {
    $content = New-Object System.Net.Http.StringContent('{}', [System.Text.Encoding]::UTF8, 'application/json')
    $null = $httpClient.PostAsync("http://127.0.0.1:$Port/api/cleanup/snooze-patrol", $content).GetAwaiter().GetResult()
  } catch {}
})

# Hover tooltip on the quota card: today's requests, tokens, cost and TTFT (from /pet-summary).
$script:todayTipText = $null
function Set-TodayTooltip([string]$text) {
  if ([string]::IsNullOrEmpty($text)) {
    $quotaPillBorder.ToolTip = $null
    $script:todayTipText = $null
    return
  }
  if ($null -eq $script:todayTipText) {
    $tb = New-Object System.Windows.Controls.TextBlock
    $tb.FontSize = 11
    $tb.LineHeight = 17
    $tb.Foreground = $brushConverter.ConvertFromString("#E2E8F0")
    $tip = New-Object System.Windows.Controls.ToolTip
    $tip.Background = $brushConverter.ConvertFromString("#F20F172A")
    $tip.BorderBrush = $brushConverter.ConvertFromString("#334155")
    $tip.Padding = [System.Windows.Thickness]::new(10, 7, 10, 7)
    $tip.Content = $tb
    $quotaPillBorder.ToolTip = $tip
    [System.Windows.Controls.ToolTipService]::SetInitialShowDelay($quotaPillBorder, 350)
    [System.Windows.Controls.ToolTipService]::SetShowDuration($quotaPillBorder, 20000)
    $script:todayTipText = $tb
  }
  $script:todayTipText.Text = $text
}

function Get-PetSummaryUrl {
  $fg = Get-ForegroundHarness
  $idleSec = [Win32Focus]::GetIdleSeconds()
  $qns = [Win32Focus]::GetNotificationState()
  $url = "http://127.0.0.1:$Port/pet-summary?idleSec=$idleSec&qns=$qns"
  if ($fg) { $url += "&fg=$fg" }
  return $url
}

# Synchronous refresh, for the few places that need the result right away (menu clicks, show again).
function Update-PetSummary {
  try { Apply-PetSummary ($httpClient.GetStringAsync((Get-PetSummaryUrl)).GetAwaiter().GetResult()) -Force } catch {}
}

$script:lastSummaryJson = ""
$script:lastSummaryAt = [DateTime]::MinValue
function Apply-PetSummary([string]$json, [switch]$Force) {
  if ([string]::IsNullOrEmpty($json)) { return }
  $now = [DateTime]::UtcNow
  # Unchanged data (the common case between conversation updates) costs nothing to skip.
  if (-not $Force -and $json -eq $script:lastSummaryJson -and ($now - $script:lastSummaryAt).TotalSeconds -lt 10) { return }
  $script:lastSummaryJson = $json
  $script:lastSummaryAt = $now
  try {
    $d = $json | ConvertFrom-Json
    $quotaHarness = if ($d.appType) { [string]$d.appType } elseif ($d.activeHarness) { [string]$d.activeHarness } else { "default" }
    Apply-QuotaCardTheme $quotaHarness
    if ($null -ne $d.petConfigVersion -and [int]$d.petConfigVersion -ne $script:lastPetConfigVersion) {
      $script:lastPetConfigVersion = [int]$d.petConfigVersion
      Load-CustomPetConfig
    }
    if ($null -ne $d.petBehavior) {
      $script:snapEdges = if ($null -ne $d.petBehavior.snapEdges) { [bool]$d.petBehavior.snapEdges } else { $true }
      $script:autoHideEnabled = if ($null -ne $d.petBehavior.autoHide) { [bool]$d.petBehavior.autoHide } else { $false }
      $script:doubleClickPet = if ($null -ne $d.petBehavior.doubleClickPet) { [bool]$d.petBehavior.doubleClickPet } else { $false }
      $ct = ($null -ne $d.petBehavior.clickThrough -and [bool]$d.petBehavior.clickThrough)
      if ($ct -ne $script:clickThrough) {
        $script:clickThrough = $ct
        Update-ClickThroughMenu
      }
      if ($null -ne $d.petBehavior.sound) {
        $snd = $d.petBehavior.sound
        $script:soundEnabled = [bool]$snd.enabled
        $script:soundPack = if ($snd.pack) { [string]$snd.pack } else { "retro" }
        $script:soundVolume = if ($null -ne $snd.volume) { [int]$snd.volume } else { 70 }
        $script:soundOnWaiting = if ($null -ne $snd.onWaiting) { [bool]$snd.onWaiting } else { $true }
        $script:soundOnDone = if ($null -ne $snd.onDone) { [bool]$snd.onDone } else { $true }
        $script:soundOnPet = if ($null -ne $snd.onPet) { [bool]$snd.onPet } else { $true }
        $script:soundOnError = if ($null -ne $snd.onError) { [bool]$snd.onError } else { $true }
      }
    }
    if ($d.petState) {
      $newState = [string]$d.petState
      if ($script:prevPetState -eq "sleeping" -and $newState -eq "idle") {
        $script:stretchUntil = [DateTime]::UtcNow.AddMilliseconds(600)
      }
      if ($newState -eq "error" -and $script:prevPetState -ne "error") {
        Play-PetSound "error"
      }
      # Custom pets pick their frames (and transition clips) in the per-frame action resolver.
      if ($newState -ne $script:petState) { $script:petState = $newState }
      $script:prevPetState = $newState
    }
    $script:petMood = if ($d.petMood) { [string]$d.petMood } else { "" }
    $script:dndActive = ($null -ne $d.dnd -and [bool]$d.dnd.active)
    Update-ApprovalBubble $d.pendingApprovals

    if ($null -ne $d.doneEvent -and $d.doneEvent.id -and ([string]$d.doneEvent.id -ne $script:lastDoneId)) {
      $doneId = [string]$d.doneEvent.id
      $script:lastDoneId = $doneId
      $script:doneJumpUntil = [DateTime]::UtcNow.AddMilliseconds($(if ($script:dndActive) { 2000 } else { 900 }))
      if (-not $script:dndActive -and -not $script:isPetHidden) {
        $doneAppId = if ($d.doneEvent.appId) { [string]$d.doneEvent.appId } else { ($doneId -split ':')[0] }
        $doneLabel = if ($d.doneEvent.appLabel -and ([string]$d.doneEvent.appLabel).Trim()) {
          ([string]$d.doneEvent.appLabel).Trim()
        } else {
          switch ($doneAppId) {
            "agy"            { "Antigravity" }
            "codex"          { "Codex" }
            "claude"         { "Claude" }
            "claude-desktop" { "Claude Desktop" }
            default          { if ($doneAppId) { $doneAppId } else { "AI" } }
          }
        }
        $doneTitle = if ($d.doneEvent.title) { ([string]$d.doneEvent.title).Trim() } else { "" }
        if ($doneTitle -eq "任务") { $doneTitle = "" }
        if ($doneTitle.Length -gt 18) { $doneTitle = $doneTitle.Substring(0, 17) + "…" }
        $doneSummary = if ($d.doneEvent.summary) { ([string]$d.doneEvent.summary).Trim() } else { "" }
        $durText = ""
        if ($null -ne $d.doneEvent.durationMs -and [long]$d.doneEvent.durationMs -ge 2000) {
          $sec = [int][Math]::Round([double]$d.doneEvent.durationMs / 1000.0)
          if ($sec -ge 60) {
            $mins = [int][Math]::Floor($sec / 60)
            $rem = $sec % 60
            $durText = if ($rem -eq 0) { "${mins}分钟" } else { "${mins}分${rem}秒" }
          } else {
            $durText = "${sec}秒"
          }
        }
        $script:doneClickAppId = $doneAppId
        $script:doneClickEntry = if ($d.doneEvent.entrypoint) { [string]$d.doneEvent.entrypoint } else { "" }
        $clickAct = if ($script:doneClickAppId) { { Focus-TargetApp $script:doneClickAppId $script:doneClickEntry } } else { $null }
        $doneSeconds = if ($doneSummary) { 8.5 } else { 6.5 }
        Show-NoticeBubble -text $doneTitle -onClick $clickAct -seconds $doneSeconds -Harness $doneAppId -Badge $doneLabel -Status "回答完成" -Meta $durText -Detail $doneSummary
        Play-PetSound "done"
      }
    }

    # Context menu updates
    $menuJumpWaiting.Visibility = if ($script:petState -eq "waiting") { [System.Windows.Visibility]::Visible } else { [System.Windows.Visibility]::Collapsed }
    if ($null -ne $d.growth) {
      $menuGrowthInfo.Header = "🐾 已陪伴 $($d.growth.daysTotal) 天 · 今日摸头 $($d.growth.petsToday) 次"
      if ($null -ne $d.growth.milestone -and [int]$d.growth.milestone -gt $script:lastMilestoneShown) {
        $script:lastMilestoneShown = [int]$d.growth.milestone
        Show-NoticeBubble "🎉 已陪伴你第 $($d.growth.milestone) 天啦！"
      }
    }
    if ($script:dndActive) {
      $dndMsg = "🌙 勿扰中"
      if ($null -ne $d.dnd.until) {
        $remMin = [Math]::Max(1, [int][Math]::Ceiling(([long]$d.dnd.until - [DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds()) / 60000.0))
        $dndMsg = "🌙 勿扰中，还剩 $remMin 分钟"
      }
      $menuDndInfo.Header = $dndMsg
      $menuDndInfo.Visibility = [System.Windows.Visibility]::Visible
    } else {
      $menuDndInfo.Visibility = [System.Windows.Visibility]::Collapsed
    }

    # Auto-hide slide-out on urgent state (unless DND)
    if ($script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right")) {
      $urgent = ($script:petState -eq "waiting" -or $script:petState -eq "error" -or $script:petState -eq "done") -and (-not $script:dndActive)
      if ($urgent -and $script:isAutoHidden) {
        Set-AutoHideState $false
      } elseif (-not $urgent -and -not $script:isHovered -and -not $script:isAutoHidden) {
        Set-AutoHideState $true
      }
    } elseif ($script:isAutoHidden -and -not $script:autoHideEnabled) {
      Set-AutoHideState $false
    }

    if ($d.ok) {
      $appLabel.Text = [string]$d.appLabel
      $latencyText.Text = [string]$d.latencyText
      Set-TodayTooltip ([string]$d.todayText)

      $fallback5h = if ($null -ne $d.percent) { [double]$d.percent } else { 38 }
      $pace5h = Set-QuotaBarVisual -q $d.quota5h -fallbackText ([string]$d.primaryText) -totalWidth 232.0 `
        -timeFill $bar5hTimeFill -usedFill $bar5hUsedFill -overshootFill $bar5hOvershootFill -timeTick $bar5hTimeTick `
        -mainTextBlock $primaryText -resetTextBlock $primaryResetText -paceTextBlock $primaryPaceText `
        -accentHex $script:currentQuotaAccent -fallbackPct $fallback5h

      # Backend sets has5h=false when only a weekly/cycle window exists: hide the 5h row so the card is shorter.
      $has5h = -not ($null -ne $d.has5h -and -not [bool]$d.has5h)
      $vis5h = if ($has5h) { [System.Windows.Visibility]::Visible } else { [System.Windows.Visibility]::Collapsed }
      $quota5hRow.Visibility = $vis5h
      $quota5hBarRow.Visibility = $vis5h

      $paceWeek = Set-QuotaBarVisual -q $d.quotaWeekly -fallbackText ([string]$d.secondaryText) -totalWidth 232.0 `
        -timeFill $barWeekTimeFill -usedFill $barWeekUsedFill -overshootFill $barWeekOvershootFill -timeTick $barWeekTimeTick `
        -mainTextBlock $secondaryText -resetTextBlock $weeklyResetText -paceTextBlock $weeklyPaceText `
        -accentHex $script:currentQuotaAccent -fallbackPct 12

      if (-not $has5h) { $pace5h = $paceWeek }
      $colorHex = $script:currentQuotaAccent
      if ($pace5h -eq "danger" -or ($null -ne $d.percent -and [double]$d.percent -ge 90)) { $colorHex = "#F43F5E" }
      elseif ($pace5h -eq "fast" -or ($null -ne $d.percent -and [double]$d.percent -ge 70)) { $colorHex = "#F59E0B" }
      $brush = $brushConverter.ConvertFromString($colorHex)
      $statusDot.Fill = $brush
      $foreheadGem.Fill = $brush
    }
    if ($null -ne $d.conversations -and $d.conversations.Count -gt 0) {
      $c1 = $d.conversations[0]
      $script:conv1AppId = [string]$c1.appId
      $script:conv1Entry = [string]$c1.entrypoint
      $isWait = [bool]$c1.isWaitingAnswer
      $script:isConvWaiting = $isWait
      Update-WaitingBubble $c1
      Apply-ConvCardTheme $script:conv1AppId

      $c1St = Get-HarnessStyle $script:conv1AppId
      $c1AccentBrush = $brushConverter.ConvertFromString($c1St.Accent)
      $convDot.Fill = if ($isWait) { $c1AccentBrush } elseif ($c1.isThinking) { $activeDotBrush } else { $inactiveDotBrush }
      $convAskBadge.Visibility = if ($isWait) { [System.Windows.Visibility]::Visible } else { [System.Windows.Visibility]::Collapsed }
      $convApp.Text = [string]$c1.appLabel
      $convTitle.Text = [string]$c1.title
      $convTitle.Foreground = $activeTextBrush
      if ($c1.contextText) {
        $convContext.Text = [string]$c1.contextText
        $convContext.Visibility = [System.Windows.Visibility]::Visible
      } else {
        $convContext.Text = ""
        $convContext.Visibility = [System.Windows.Visibility]::Collapsed
      }
      # Timer first so it survives when the detail line is trimmed.
      $el1 = [string]$c1.elapsedText
      $convThinking.Text = if ([string]::IsNullOrEmpty($el1)) { [string]$c1.thinking } else { "⏱ $el1 · $([string]$c1.thinking)" }
      $convThinking.Visibility = if ([string]::IsNullOrEmpty([string]$c1.thinking)) { [System.Windows.Visibility]::Collapsed } else { [System.Windows.Visibility]::Visible }
      $convThinking.Foreground = if ($isWait) { $warnTextBrush } elseif ($c1.isThinking) { $activeTextBrush } else { $inactiveTextBrush }

      if ($isWait -and $null -ne $c1.questionOptions -and $c1.questionOptions.Count -gt 0) {
        $optParts = @()
        for ($i = 0; $i -lt $c1.questionOptions.Count; $i++) {
          $optParts += "[$($i + 1)] $($c1.questionOptions[$i])"
        }
        $convOptions.Text = ($optParts -join "  ")
        $convOptions.Visibility = [System.Windows.Visibility]::Visible
      } else {
        $convOptions.Visibility = [System.Windows.Visibility]::Collapsed
      }

      if ($d.conversations.Count -gt 1) {
        $c2 = $d.conversations[1]
        $script:conv2AppId = [string]$c2.appId
        $script:conv2Entry = [string]$c2.entrypoint
        $c2St = Get-HarnessStyle $script:conv2AppId
        $conv2Row.Visibility = [System.Windows.Visibility]::Visible
        $conv2Dot.Fill = if ($c2.isWaitingAnswer) { $warnBrush } elseif ($c2.isThinking) { $activeDotBrush } else { $inactiveDotBrush }
        $conv2AppBadge.Background = $brushConverter.ConvertFromString($c2St.BadgeBg)
        $conv2AppBadge.BorderBrush = $brushConverter.ConvertFromString($c2St.BadgeBorder)
        $conv2App.Foreground = $brushConverter.ConvertFromString($c2St.BadgeText)
        $conv2App.Text = [string]$c2.appLabel
        $prefix2 = if ($c2.isWaitingAnswer) { "[提问中] " } else { "" }
        $el2 = [string]$c2.elapsedText
        $head2 = if ([string]::IsNullOrEmpty($el2)) { "$prefix2$($c2.title)" } else { "$prefix2$($c2.title) · $el2" }
        $conv2Text.Text = if ([string]::IsNullOrEmpty([string]$c2.thinking)) { $head2 } else { "$head2 · $($c2.thinking)" }
        $conv2Text.Foreground = if ($c2.isWaitingAnswer) { $warnTextBrush } else { $activeTextBrush }
        if ($c2.contextText) {
          $conv2Context.Text = [string]$c2.contextText
          $conv2Context.Visibility = [System.Windows.Visibility]::Visible
        } else {
          $conv2Context.Text = ""
          $conv2Context.Visibility = [System.Windows.Visibility]::Collapsed
        }
      } else {
        $script:conv2AppId = ""
        $conv2Context.Text = ""
        $conv2Context.Visibility = [System.Windows.Visibility]::Collapsed
        $conv2Row.Visibility = [System.Windows.Visibility]::Collapsed
      }
    } else {
      $script:conv1AppId = ""
      $script:conv2AppId = ""
      $script:isConvWaiting = $false
      Update-WaitingBubble $null
      Apply-ConvCardTheme $quotaHarness
      $convDot.Fill = $inactiveDotBrush
      $convAskBadge.Visibility = [System.Windows.Visibility]::Collapsed
      $convApp.Text = "Session"
      $convTitle.Text = "暂无进行中的对话"
      $convTitle.Foreground = $inactiveTextBrush
      $convContext.Text = ""
      $convContext.Visibility = [System.Windows.Visibility]::Collapsed
      $convThinking.Text = "等待会话活动…"
      $convThinking.Foreground = $inactiveTextBrush
      $convOptions.Visibility = [System.Windows.Visibility]::Collapsed
      $conv2Row.Visibility = [System.Windows.Visibility]::Collapsed
    }

    if ($null -ne $d.digest -and [string]$d.digest) {
      $dig = [string]$d.digest
      if ($dig -ne $script:lastDigestText) {
        $script:lastDigestText = $dig
        Show-NoticeBubble $dig
        Invoke-BridgeSimple "pet-event?kind=digestShown"
      }
    } else {
      $script:lastDigestText = ""
    }

    if ($null -ne $d.notice -and $d.notice.id -and ([string]$d.notice.id -ne $script:lastNoticeId)) {
      $script:lastNoticeId = [string]$d.notice.id
      Show-NoticeBubble ([string]$d.notice.text)
    }

    if ($null -ne $d.cleanupHint -and $d.cleanupHint.text) {
      $cleanupBubbleText.Text = "$([string]$d.cleanupHint.text) 🧹"
      $cleanupBubble.Visibility = [System.Windows.Visibility]::Visible
    } else {
      $cleanupBubble.Visibility = [System.Windows.Visibility]::Collapsed
    }

    try { Update-InteractionFromSummary $d } catch {}
  } catch {}
  Sync-Engine
}

$dataTimer = New-Object System.Windows.Threading.DispatcherTimer([System.Windows.Threading.DispatcherPriority]::Normal, $window.Dispatcher)
$dataTimer.Interval = [TimeSpan]::FromMilliseconds(1000)
$dataTimer.Add_Tick({
  if ($script:isPetHidden) { return }
  if ($null -eq $script:engine) { Update-PetSummary; return }
  # Fetch runs on a worker thread and dispatches OnSummary immediately when done (no extra tick delay).
  try { $script:engine.FetchSummary((Get-PetSummaryUrl)) } catch {}
})
$dataTimer.Start()

# Visibility is polled by PetEngine on a background thread (see Start-PetEngine).

# ---- Custom pet: per-action frames + one-shot transition clips ----
# pet-config.json: framePaths = idle loop; states.<action> = { framePaths, fps } for any other action.
# Transition clips are states too, played once on the way between two actions:
#   "<from>-to-<to>" (e.g. sleeping-to-idle)  >  "to-<to>"  >  "from-<from>"
$script:customStateFrames = @{}
$script:customStateFps = @{}
$script:customIdleFps = 7
$script:customPetName = ""
$script:lastPetConfigVersion = -1
$script:player = $null
$script:loopKey = ""
$script:targetKey = ""
$script:appliedVisualKey = ""

function Read-BitmapFrames($paths) {
  $list = @()
  if (-not $paths) { return ,$list }
  foreach ($fp in $paths) {
    if ($fp -and (Test-Path -LiteralPath $fp)) {
      try {
        $bytes = [System.IO.File]::ReadAllBytes($fp)
        if ($bytes.Length -gt 0) {
          $ms = New-Object System.IO.MemoryStream(,$bytes)
          $bmp = New-Object System.Windows.Media.Imaging.BitmapImage
          $bmp.BeginInit()
          $bmp.CacheOption = [System.Windows.Media.Imaging.BitmapCacheOption]::OnLoad
          $bmp.StreamSource = $ms
          $bmp.EndInit()
          $bmp.Freeze()
          $ms.Dispose()
          $list += $bmp
        }
      } catch {}
    }
  }
  return ,$list
}

function Load-CustomPetConfig {
  $script:customStateFrames = @{}
  $script:customStateFps = @{}
  $script:customIdleFps = 7
  $script:customPetName = ""
  $script:player = $null
  $script:loopKey = ""
  $script:targetKey = ""
  $script:appliedVisualKey = ""

  if ($PetConfigPath -and (Test-Path -LiteralPath $PetConfigPath)) {
    try {
      $petCfg = Get-Content -Raw -Encoding UTF8 -LiteralPath $PetConfigPath | ConvertFrom-Json
      if ($petCfg.mode -eq "custom") {
        $script:customPetName = [string]$petCfg.name
        if ($petCfg.fps -and $petCfg.fps -gt 0) { $script:customIdleFps = [double]$petCfg.fps }
        $idleFrames = Read-BitmapFrames $petCfg.framePaths
        if ($idleFrames.Count -gt 0) {
          $script:customStateFrames["idle"] = $idleFrames
          $script:customStateFps["idle"] = $script:customIdleFps
        }
        if ($null -ne $petCfg.states) {
          foreach ($prop in $petCfg.states.PSObject.Properties) {
            $stVal = $prop.Value
            $stFrames = Read-BitmapFrames $stVal.framePaths
            if ($stFrames.Count -gt 0) {
              $script:customStateFrames[$prop.Name] = $stFrames
              $script:customStateFps[$prop.Name] = if ($stVal.fps -and $stVal.fps -gt 0) { [double]$stVal.fps } else { $script:customIdleFps }
            }
          }
        }
      }
    } catch {}
  }

  if ($null -ne $script:engine) {
    $script:engine.ClearCustom()
    $script:engine.CustomIdleFps = $script:customIdleFps
    foreach ($k in $script:customStateFrames.Keys) {
      # Typed array: a plain PowerShell array would reach C# as PSObject wrappers, not images.
      $typed = [System.Windows.Media.ImageSource[]]@($script:customStateFrames[$k])
      $script:engine.AddCustom($k, $typed, [double]$script:customStateFps[$k])
    }
  }
  if ($script:customStateFrames.Count -gt 0) {
    $catCanvas.Visibility = [System.Windows.Visibility]::Collapsed
    $customPetImage.Visibility = [System.Windows.Visibility]::Visible
  } else {
    $customPetImage.Source = $null
    $customPetImage.Visibility = [System.Windows.Visibility]::Collapsed
    $catCanvas.Visibility = [System.Windows.Visibility]::Visible
  }
}

Load-CustomPetConfig

# ---- Pass-through mode: faint + click-through while the cursor is over the pet; Ctrl restores ----
$script:clickThrough = $false
$script:clickThroughApplied = $false
$petContextMenu = $window.FindName("PetContextMenu")
$menuClickThrough = $window.FindName("MenuClickThrough")

function Update-ClickThroughMenu {
  $menuClickThrough.Header = if ($script:clickThrough) { "✅ 穿透模式已开启（点此关闭）" } else { "🫥 穿透模式（按住 Ctrl 可操作）" }
}

$menuClickThrough.Add_Click({
  $script:clickThrough = -not $script:clickThrough
  Sync-Engine
  Update-ClickThroughMenu
  $on = if ($script:clickThrough) { "1" } else { "0" }
  Invoke-BridgeSimple "set-click-through?on=$on"
})

# Click-through and the hover fade are applied every frame by PetEngine.

# ---- Tray reminder while the pet is hidden and a conversation waits for an answer ----
# The main tray icon belongs to panel-host.exe, which cannot change its icon, so the pet adds a
# temporary second icon and removes it when nothing waits or the pet is shown again.
$script:waitTray = $null
$script:waitTrayIcon = $null
$script:waitTrayApp = ""
$script:waitTrayEntry = ""

function New-WaitingTrayIcon {
  $bmp = New-Object System.Drawing.Bitmap 32, 32
  $g = [System.Drawing.Graphics]::FromImage($bmp)
  try {
    $g.SmoothingMode = [System.Drawing.Drawing2D.SmoothingMode]::AntiAlias
    $g.TextRenderingHint = [System.Drawing.Text.TextRenderingHint]::AntiAliasGridFit
    $basePath = Join-Path $PSScriptRoot "..\assets\tray-icon.png"
    if (Test-Path $basePath) {
      $img = [System.Drawing.Image]::FromFile((Resolve-Path $basePath).Path)
      try { $g.DrawImage($img, 0, 0, 32, 32) } finally { $img.Dispose() }
    }
    $amber = New-Object System.Drawing.SolidBrush ([System.Drawing.Color]::FromArgb(255, 245, 158, 11))
    $ring = New-Object System.Drawing.Pen ([System.Drawing.Color]::FromArgb(255, 15, 23, 42)), 2
    $g.FillEllipse($amber, 13, 13, 18, 18)
    $g.DrawEllipse($ring, 13, 13, 18, 18)
    $font = New-Object System.Drawing.Font "Segoe UI", 11, ([System.Drawing.FontStyle]::Bold), ([System.Drawing.GraphicsUnit]::Pixel)
    $fmt = New-Object System.Drawing.StringFormat
    $fmt.Alignment = [System.Drawing.StringAlignment]::Center
    $fmt.LineAlignment = [System.Drawing.StringAlignment]::Center
    $g.DrawString("!", $font, [System.Drawing.Brushes]::Black, (New-Object System.Drawing.RectangleF 13, 13, 18, 18), $fmt)
    $amber.Dispose(); $ring.Dispose(); $font.Dispose(); $fmt.Dispose()
  } finally { $g.Dispose() }
  $icon = [System.Drawing.Icon]::FromHandle($bmp.GetHicon())
  $bmp.Dispose()
  return $icon
}

function Update-WaitingTray([bool]$waiting, $conv) {
  $show = $script:isPetHidden -and $waiting -and ($null -ne $conv)
  if (-not $show) {
    if ($null -ne $script:waitTray -and $script:waitTray.Visible) { $script:waitTray.Visible = $false }
    return
  }
  if ($null -eq $script:waitTray) {
    try {
      if ($null -eq $script:waitTrayIcon) { $script:waitTrayIcon = New-WaitingTrayIcon }
      $ni = New-Object System.Windows.Forms.NotifyIcon
      $ni.Icon = $script:waitTrayIcon
      $ni.Add_MouseClick({
        param($s, $e)
        if ($e.Button -ne [System.Windows.Forms.MouseButtons]::Left) { return }
        Focus-TargetApp $script:waitTrayApp $script:waitTrayEntry
        Invoke-BridgeSimple "pet-event?kind=waitingJump"
      })
      $script:waitTray = $ni
    } catch { return }
  }
  $script:waitTrayApp = [string]$conv.appId
  $script:waitTrayEntry = [string]$conv.entrypoint
  $tip = "CC Pet：$([string]$conv.appLabel) 在等你回答 · $([string]$conv.title)"
  if ($tip.Length -gt 63) { $tip = $tip.Substring(0, 62) + "…" }
  $script:waitTray.Text = $tip
  if (-not $script:waitTray.Visible) { $script:waitTray.Visible = $true }
}

# While hidden the regular 1.5 s refresh is paused, so poll lightly for waiting conversations.
$hiddenWaitTimer = New-Object System.Windows.Threading.DispatcherTimer
$hiddenWaitTimer.Interval = [TimeSpan]::FromMilliseconds(3000)
$hiddenWaitTimer.Add_Tick({
  if (-not $script:isPetHidden) {
    Update-WaitingTray $false $null
    return
  }
  $waiting = $false
  $c = $null
  try {
    $json = $httpClient.GetStringAsync("http://127.0.0.1:$Port/pet-summary").GetAwaiter().GetResult()
    $hd = $json | ConvertFrom-Json
    if ($null -ne $hd.conversations -and $hd.conversations.Count -gt 0) {
      $c = $hd.conversations[0]
      $waiting = [bool]$c.isWaitingAnswer
    }
  } catch {}
  Update-WaitingTray $waiting $c
})
$hiddenWaitTimer.Start()

$window.Add_Closed({
  if ($script:engine) { try { $script:engine.Stop() } catch {} }
  if ($script:petDeskOk) { try { [PetSense]::StopKeyCounter() } catch {} }
  if ($null -ne $script:waitTray) {
    $script:waitTray.Visible = $false
    $script:waitTray.Dispose()
  }
})

# =====================================================================================
# Desktop interactions: eye tracking, app reactions, typing rhythm, system state, roaming
# on window tops with throw physics, chase/startle, session acting, file drop, clipboard
# error helper and quota-as-hunger. Toggles persist in pet-interactions.json.
# =====================================================================================
$visVisible = [System.Windows.Visibility]::Visible
$visCollapsed = [System.Windows.Visibility]::Collapsed
$bodyEllipse = $window.FindName("BodyEllipse")
$bellyEllipse = $window.FindName("BellyEllipse")
$glasses = $window.FindName("Glasses")
$yawnMouth = $window.FindName("YawnMouth")
$smileMouth = $window.FindName("SmileMouth")
$actionIcon = $window.FindName("ActionIcon")
$actionIconFlip = $window.FindName("ActionIconFlip")
$actionIconRotate = $window.FindName("ActionIconRotate")
$actionIconShift = $window.FindName("ActionIconShift")
$menuRoam = $window.FindName("MenuRoam")
$menuInteract = $window.FindName("MenuInteract")
$menuSatietyInfo = $window.FindName("MenuSatietyInfo")
$customFlip = $window.FindName("CustomFlip")
$dropMenu = $window.Resources["DropMenu"]
function Find-DropItem([string]$n) { return [System.Windows.LogicalTreeHelper]::FindLogicalNode($dropMenu, $n) }
$dropTitle = Find-DropItem "DropMenuTitle"
$dropCopyPath = Find-DropItem "DropCopyPath"
$dropClaudeHere = Find-DropItem "DropClaudeHere"
$dropTerminalHere = Find-DropItem "DropTerminalHere"
$dropVsCode = Find-DropItem "DropVsCode"
$dropReveal = Find-DropItem "DropReveal"
$script:rootGridBg = $rootGrid.Background

# ---- settings ----
$script:ix = @{
  roam = $false; wander = $true; eyeFollow = $true; appReact = $true; typing = $true; system = $true
  chase = $true; session = $true; hunger = $true; clipboard = $true; chatter = $true
}
$script:ixDefs = @(
  @{ Key = "eyeFollow"; Label = "👀 眼睛跟着鼠标" },
  @{ Key = "appReact";  Label = "🪟 对前台应用做反应 / 全屏时安静" },
  @{ Key = "typing";    Label = "⌨️ 感知打字节奏（只计数，不记录按键）" },
  @{ Key = "system";    Label = "🌡️ 系统状态（CPU / 内存 / 电量 / 深夜）" },
  @{ Key = "chase";     Label = "🐭 追鼠标 / 被鼠标吓一跳" },
  @{ Key = "wander";    Label = "🚶 漫游时自己溜达" },
  @{ Key = "session";   Label = "🎭 演出 AI 会话动作" },
  @{ Key = "hunger";    Label = "🍖 额度饱腹度（胖瘦 / 吃饭）" },
  @{ Key = "clipboard"; Label = "📋 复制报错时提示（仅本地匹配）" }
)
$script:ixPath = if ($PetConfigPath) { Join-Path (Split-Path -Parent $PetConfigPath) "pet-interactions.json" } else { Join-Path $env:APPDATA "cc-pet\pet-interactions.json" }

function Load-InteractionSettings {
  try {
    if (Test-Path -LiteralPath $script:ixPath) {
      $o = Get-Content -Raw -Encoding UTF8 -LiteralPath $script:ixPath | ConvertFrom-Json
      foreach ($k in @($script:ix.Keys)) {
        if ($null -ne $o.$k) { $script:ix[$k] = [bool]$o.$k }
      }
      if ($null -ne $o.customFacing) {
        foreach ($prop in $o.customFacing.PSObject.Properties) { $script:customFacing[$prop.Name] = [string]$prop.Value }
      }
    }
  } catch {}
}

# Which way a custom picture faces, per pet name: none | left | right. Used to mirror plain
# "walk" / "fall" / "jump" / "drag" frames; walk_left / walk_right are never mirrored.
$script:customFacing = @{}
function Get-CustomFacing {
  $n = $script:customPetName
  if ($n -and $script:customFacing.ContainsKey($n)) { return $script:customFacing[$n] }
  return "none"
}

function Save-InteractionSettings {
  try {
    $o = [ordered]@{}
    foreach ($k in ($script:ix.Keys | Sort-Object)) { $o[$k] = [bool]$script:ix[$k] }
    $o["customFacing"] = $script:customFacing
    $dir = Split-Path -Parent $script:ixPath
    if (-not (Test-Path -LiteralPath $dir)) { $null = New-Item -ItemType Directory -Path $dir -Force }
    [System.IO.File]::WriteAllText($script:ixPath, ($o | ConvertTo-Json), (New-Object System.Text.UTF8Encoding($false)))
  } catch {}
}

$script:ixMenuItems = @{}
function Build-InteractionMenu {
  foreach ($def in $script:ixDefs) {
    $mi = New-Object System.Windows.Controls.MenuItem
    $mi.Tag = $def.Key
    $mi.StaysOpenOnClick = $true
    $mi.Add_Click({
      param($s, $e)
      $k = [string]$s.Tag
      $script:ix[$k] = -not $script:ix[$k]
      Apply-InteractionSetting $k
      Save-InteractionSettings
      Update-InteractionMenu
    })
    $null = $menuInteract.Items.Add($mi)
    $script:ixMenuItems[$def.Key] = @{ Item = $mi; Label = $def.Label }
  }
  $null = $menuInteract.Items.Add((New-Object System.Windows.Controls.Separator))
  $fm = New-Object System.Windows.Controls.MenuItem
  $fm.StaysOpenOnClick = $true
  $fm.ToolTip = "告诉宠物你的图片朝哪边，走路 / 下落时会自动镜像（walk_left / walk_right 不受影响）"
  $fm.Add_Click({
    $n = $script:customPetName
    if (-not $n) { return }
    $next = switch (Get-CustomFacing) { "none" { "left" } "left" { "right" } default { "none" } }
    $script:customFacing[$n] = $next
    Save-InteractionSettings
    Update-InteractionMenu
  })
  $null = $menuInteract.Items.Add($fm)
  $script:facingMenuItem = $fm
  # The pet (and so its name / facing) can change while running; refresh labels whenever the menu opens.
  $petContextMenu.Add_Opened({ Update-InteractionMenu })
}

function Update-InteractionMenu {
  Sync-Engine
  foreach ($k in $script:ixMenuItems.Keys) {
    $m = $script:ixMenuItems[$k]
    $mark = if ($script:ix[$k]) { "✅" } else { "⬜" }
    $m.Item.Header = "$mark $($m.Label)"
  }
  if ($null -ne $script:facingMenuItem) {
    $hasCustom = [bool]$script:customPetName
    $label = switch (Get-CustomFacing) { "left" { "朝左" } "right" { "朝右" } default { "不翻转" } }
    $script:facingMenuItem.Header = if ($hasCustom) { "↔️ 自定义图片朝向：$label（点击切换）" } else { "↔️ 自定义图片朝向（使用自定义宠物时可用）" }
    $script:facingMenuItem.IsEnabled = $hasCustom
  }
  if (-not $script:petDeskOk) {
    $menuRoam.Header = "🐾 桌面漫游（当前环境不可用）"
    $menuRoam.IsEnabled = $false
  } else {
    $menuRoam.Header = if ($script:roamActive) { "🏠 结束漫游，回到原位" } else { "🐾 桌面漫游（站到窗口上）" }
  }
}

$menuRoam.Add_Click({
  $script:ix.roam = -not $script:roamActive
  Apply-InteractionSetting "roam"
  Save-InteractionSettings
  Update-InteractionMenu
})

function Apply-InteractionSetting([string]$k) {
  switch ($k) {
    "roam" { if ($script:ix.roam) { Enter-RoamMode } else { Exit-RoamMode } }
    "typing" {
      if ($script:petDeskOk) {
        if ($script:ix.typing) { [PetSense]::StartKeyCounter() } else { [PetSense]::StopKeyCounter(); $script:typingLevel = 0 }
      }
    }
    "hunger" { if (-not $script:ix.hunger) { $menuSatietyInfo.Visibility = $visCollapsed } }
  }
}

# ---- speech bubbles with cooldowns ----
$script:sayCooldowns = @{}
$script:lastSayAt = [DateTime]::MinValue
function Pick($arr) { return $arr[(Get-Random -Maximum $arr.Count)] }
function Pet-Say([string]$key, [string]$text, [int]$cooldownSec = 1800, [scriptblock]$Action = $null, [switch]$Force) {
  # Status chatter is off: the pet shows how it feels through its poses, not through pop-up bubbles.
  return
  if ([string]::IsNullOrEmpty($text)) { return }
  if (-not $Force -and -not $script:ix.chatter) { return }
  if ($script:dndActive -or $script:isPetHidden) { return }
  $now = [DateTime]::UtcNow
  if ($script:sayCooldowns.ContainsKey($key) -and $now -lt $script:sayCooldowns[$key]) { return }
  if (-not $Force) {
    if ($noticeBubble.Visibility -eq $visVisible) { return }
    if (($now - $script:lastSayAt).TotalSeconds -lt 45) { return }
    if ($script:quietFullscreen) { return }
  }
  $script:sayCooldowns[$key] = $now.AddSeconds($cooldownSec)
  $script:lastSayAt = $now
  Show-NoticeBubble $text $Action
}

# ---- geometry helpers ----
$script:dpiScale = 1.0
function Update-DpiScale {
  try {
    $src = [System.Windows.PresentationSource]::FromVisual($window)
    if ($null -ne $src -and $null -ne $src.CompositionTarget) {
      $m = $src.CompositionTarget.TransformToDevice.M11
      if ($m -gt 0) { $script:dpiScale = $m }
    }
  } catch {}
}
function Get-PetFeetPx {
  $s = $script:dpiScale
  return @{ X = ($window.Left + $window.Width / 2.0) * $s; Y = ($window.Top + $window.Height - $(if ($script:engine) { $script:engine.FeetOffsetDip } else { 12.0 })) * $s }
}

# ---- 5/6. roaming on window tops ----
$script:roamHome = $null
$script:roamLastSent = ""
function Enter-RoamMode {
  if (-not $script:petDeskOk -or $script:roamActive -or $script:selfHwnd -eq [IntPtr]::Zero) { return }
  if ($script:isAutoHidden) { Set-AutoHideState $false }
  $script:roamHome = @{ Left = $window.Left; Top = $window.Top }
  $script:roamActive = $true
  $script:snapEdge = "none"
  Update-CardsVisibility
  # Fully transparent background: clicks fall through everywhere except the pet and its bubbles.
  $rootGrid.Background = [System.Windows.Media.Brushes]::Transparent
  $catScale.CenterY = 100
  Update-DpiScale
  $window.UpdateLayout()
  $fp = Get-PetFeetPx
  [PetRoam]::Enter($script:selfHwnd, $fp.X, $fp.Y)
  Sync-Engine
  Pet-Say "roamStart" (Pick @("出门溜达咯～ 🐾", "让我去你的窗口上坐坐！")) 60
}
function Exit-RoamMode {
  if (-not $script:roamActive) { return }
  $script:roamActive = $false
  if ($script:petDeskOk) { [PetRoam]::Exit() }
  Sync-Engine
  $rootGrid.Background = $script:rootGridBg
  $catScale.CenterY = 60
  Update-CardsVisibility
  if ($null -ne $script:roamHome) {
    $window.Left = $script:roamHome.Left
    $window.Top = $script:roamHome.Top
  }
  Snap-ToNearestEdge
  Send-PetMoved
}

# ---- per-frame state ----
$script:eyeOx = 0.0
$script:eyeOy = 0.0
$script:bodyW = 56.0
$script:startledUntil = [DateTime]::MinValue
$script:lastStartleAt = [DateTime]::MinValue
$script:yawnUntil = [DateTime]::MinValue
$script:eatUntil = [DateTime]::MinValue
$script:landSquashUntil = [DateTime]::MinValue
$script:dizzyUntil = [DateTime]::MinValue
$script:dragOverUntil = [DateTime]::MinValue
$script:chargeFlashUntil = [DateTime]::MinValue
$script:focusApp = $false
$script:typingLevel = 0
$script:sessionAction = ""
$script:cpuHot = $false
$script:lowBattery = $false
$script:satiety = $null
$script:appliedVisualKey = ""

# ---- 3. typing rhythm + yawns ----
$script:keyHist = New-Object System.Collections.Generic.Queue[int]
$script:lastKeyCount = -1
$script:fastTypingSince = $null
$script:yawnedThisIdle = $false
function Update-TypingRhythm {
  if (-not ($script:ix.typing -and $script:petDeskOk -and [PetSense]::KeyCounterRunning)) {
    $script:typingLevel = 0
    $script:lastKeyCount = -1
    return
  }
  $k = [PetSense]::KeyCount
  $delta = if ($script:lastKeyCount -lt 0) { 0 } else { [Math]::Max(0, $k - $script:lastKeyCount) }
  $script:lastKeyCount = $k
  $script:keyHist.Enqueue($delta)
  while ($script:keyHist.Count -gt 10) { $null = $script:keyHist.Dequeue() }
  $sum = 0
  foreach ($v in $script:keyHist) { $sum += $v }
  $kpm = $sum * 60.0 / [Math]::Max(1, $script:keyHist.Count)
  $script:typingLevel = if ($kpm -ge 200) { 2 } elseif ($kpm -ge 60) { 1 } else { 0 }
  if ($script:typingLevel -ge 2) {
    if ($null -eq $script:fastTypingSince) { $script:fastTypingSince = [DateTime]::UtcNow }
    elseif (([DateTime]::UtcNow - $script:fastTypingSince).TotalMinutes -ge 3) {
      Pet-Say "fastTyping" (Pick @("手速好快！键盘要冒烟啦 🔥", "噼里啪啦～写得好顺 ⌨️", "灵感爆发中？我给你加油！")) 3600
    }
  } else {
    $script:fastTypingSince = $null
  }
}

function Update-IdleYawn {
  $idle = [Win32Focus]::GetIdleSeconds()
  if ($idle -lt 5) { $script:yawnedThisIdle = $false }
  elseif ($idle -ge 40 -and -not $script:yawnedThisIdle) {
    $script:yawnedThisIdle = $true
    $script:yawnUntil = [DateTime]::UtcNow.AddMilliseconds(1800)
  }
}

# ---- 2. foreground app reactions + fullscreen quiet mode ----
$script:appCats = @{}
function Register-AppCat([string]$cat, [string[]]$names) { foreach ($n in $names) { $script:appCats[$n] = $cat } }
Register-AppCat "code" @("code", "code - insiders", "cursor", "windsurf", "trae", "zed", "devenv", "idea64", "pycharm64", "webstorm64", "goland64",
  "clion64", "rider64", "phpstorm64", "rustrover64", "datagrip64", "studio64", "sublime_text", "notepad++", "nvim-qt", "neovide", "fleet", "hbuilderx")
Register-AppCat "term" @("windowsterminal", "wt", "pwsh", "powershell", "cmd", "alacritty", "wezterm-gui", "mintty", "tabby", "conemu64", "openconsole", "warp")
Register-AppCat "ai" @("claude", "chatgpt", "codex", "antigravity")
Register-AppCat "browser" @("chrome", "msedge", "firefox", "brave", "opera", "vivaldi", "arc", "360se", "360chrome", "qqbrowser", "sogouexplorer", "quark")
Register-AppCat "video" @("potplayer", "potplayermini64", "potplayermini", "vlc", "mpv", "bilibili", "哔哩哔哩", "iqiyi", "qyclient", "tencentvideo",
  "qqlive", "youku", "qqmusic", "cloudmusic", "spotify", "kugou", "kwmusic")
Register-AppCat "chat" @("wechat", "weixin", "qq", "ntqq", "dingtalk", "feishu", "lark", "slack", "discord", "telegram", "teams", "ms-teams", "wxwork")
Register-AppCat "game" @("steam", "steamwebhelper", "epicgameslauncher", "wegame", "battle.net", "riotclientux", "leagueclient")
Register-AppCat "office" @("winword", "excel", "powerpnt", "wps", "et", "wpp", "onenote", "obsidian", "notion", "typora", "logseq")

$script:fgName = ""
$script:fgCat = ""
$script:fgCatSince = [DateTime]::UtcNow
$script:focusStreakStart = $null
$script:lastAiFgApp = ""
function Update-ForegroundReaction {
  if (-not $script:petDeskOk) { return }
  $now = [DateTime]::UtcNow
  $name = [PetSense]::ForegroundProcessName($PID)
  if ($name -and $name -ne "__self") {
    $cat = if ($script:appCats.ContainsKey($name)) { $script:appCats[$name] } else { "other" }
    if ($name -ne $script:fgName) {
      $script:fgName = $name
      $h = Get-ForegroundHarness
      if ($h) { $script:lastAiFgApp = $h }
    }
    if ($cat -ne $script:fgCat) {
      $script:fgCat = $cat
      $script:fgCatSince = $now
      if ($script:ix.appReact) {
        switch ($cat) {
          "chat" { if ((Get-Random -Maximum 100) -lt 30) { Pet-Say "chatApp" (Pick @("谁找你呀？👀", "去回消息吧，我帮你盯着会话～")) 3600 } }
          "game" { Pet-Say "game" "要玩游戏吗？带我一个！🎮" 7200 }
          "office" { if ((Get-Random -Maximum 100) -lt 20) { Pet-Say "office" "写文档辛苦啦，我给你捶捶背 ✍️" 7200 } }
        }
      }
    }
  }

  $idle = [Win32Focus]::GetIdleSeconds()
  $mins = ($now - $script:fgCatSince).TotalMinutes
  $script:focusApp = $script:ix.appReact -and (@("code", "term", "ai") -contains $script:fgCat)
  if ($script:ix.appReact) {
    if ($script:focusApp -and $idle -lt 300) {
      if ($null -eq $script:focusStreakStart) { $script:focusStreakStart = $now }
      elseif (($now - $script:focusStreakStart).TotalMinutes -ge 90) {
        Pet-Say "breakReminder" "已经专注 90 分钟啦，起来喝口水、伸个懒腰吧 🧘" 5400
        $script:focusStreakStart = $now
      }
    } elseif ($idle -ge 300) {
      $script:focusStreakStart = $null
    }
    if ($script:fgCat -eq "browser" -and $mins -ge 25 -and $idle -lt 120) {
      Pet-Say "browserLong" (Pick @("逛了好久网页啦，要不要回来写代码？🧐", "又在摸鱼？我可看着呢 👀", "网页里有什么好玩的，也分享给我嘛～")) 2700
    }
    if ($script:fgCat -eq "video" -and $mins -ge 3) {
      Pet-Say "video" (Pick @("在看什么好看的？我也要看！🍿", "看剧时间～我陪你 🎬")) 5400
    }
  }

  # Fullscreen app on the pet's monitor (game, F11 video, slideshow): collapse cards, dim and doze
  $full = $false
  if ($script:ix.appReact) {
    $qns = [Win32Focus]::GetNotificationState()
    $full = ($qns -eq 3 -or $qns -eq 4) -or [PetSense]::IsFullscreenOnMyMonitor($script:selfHwnd)
  }
  if ($full -ne $script:quietFullscreen) {
    $script:quietFullscreen = $full
    Update-CardsVisibility
  }
}

# ---- 4. system state ----
$script:cpuHighCount = 0
$script:wasLowBattery = $false
function Update-SystemSense {
  if (-not ($script:ix.system -and $script:petDeskOk)) {
    $script:cpuHot = $false
    $script:lowBattery = $false
    return
  }
  $cpu = [PetSense]::SampleCpu()
  if ($cpu -ge 85) { $script:cpuHighCount++ } elseif ($cpu -ge 0) { $script:cpuHighCount = 0 }
  $script:cpuHot = ($script:cpuHighCount -ge 3)
  if ($script:cpuHot) { Pet-Say "cpuHot" "CPU 好烫（$([int]$cpu)%），我都出汗了 🥵" 1800 }
  $mem = [PetSense]::MemoryLoad()
  if ($mem -ge 92) { Pet-Say "memHigh" "内存快满啦（$mem%），我有点喘不过气 😮‍💨" 3600 }

  try {
    $ps = [System.Windows.Forms.SystemInformation]::PowerStatus
    $noBattery = ([int]$ps.BatteryChargeStatus -band 128) -ne 0
    $pct = [int]([double]$ps.BatteryLifePercent * 100)
    $onAc = ($ps.PowerLineStatus -eq [System.Windows.Forms.PowerLineStatus]::Online)
    $low = (-not $noBattery) -and (-not $onAc) -and $pct -le 20
    $script:lowBattery = $low
    if ($low) {
      $script:wasLowBattery = $true
      Pet-Say "lowBattery" "电量只剩 $pct% 了，快给我充电～ 🪫" 1800 -Force
    } elseif ($script:wasLowBattery -and $onAc) {
      $script:wasLowBattery = $false
      $script:chargeFlashUntil = [DateTime]::UtcNow.AddSeconds(4)
      Pet-Say "charged" "⚡ 充上电啦，满血复活！" 300
    }
  } catch {}

  $hour = (Get-Date).Hour
  if ($hour -lt 5 -and [Win32Focus]::GetIdleSeconds() -lt 60) {
    Pet-Say "lateNight" "已经 $(Get-Date -Format 'HH:mm') 了，早点休息吧 🌙" 3600
    if ((Get-Random -Maximum 100) -lt 8) { $script:yawnUntil = [DateTime]::UtcNow.AddMilliseconds(1800) }
  }
}

# ---- 8 / 11. session acting + quota hunger, fed by /pet-summary ----
$script:prevSummaryState = ""
$script:prevSatiety = $null
$script:satietyHarness = ""
$script:conv1Label = ""
function Update-InteractionFromSummary($d) {
  $act = ""
  if ($null -ne $d.conversations -and $d.conversations.Count -gt 0) {
    $c = $d.conversations[0]
    $script:conv1Label = [string]$c.appLabel
    if ([bool]$c.isThinking -and -not [bool]$c.isWaitingAnswer) {
      $txt = [string]$c.thinking
      if ($txt -match '编辑|写入|修改代码|笔记本') { $act = "typing" }
      elseif ($txt -match '执行命令|运行|测试|构建|安装|编译') { $act = "running" }
      elseif ($txt -match '读取|搜索|查找|抓取|查看|浏览') { $act = "reading" }
      elseif ($txt -match '子代理|技能') { $act = "delegating" }
      else { $act = "pondering" }
    }
  }
  $script:sessionAction = $act

  $st = $script:petState
  if ($st -ne $script:prevSummaryState) {
    if ($script:ix.session -and $script:prevSummaryState) {
      switch ($st) {
        "done" { Pet-Say "done" (Pick @("搞定啦！🎉", "任务完成，夸夸我～ ✨", "又干完一件，好耶！")) 60 }
        "error" { Pet-Say "error" (Pick @("出错了…我挠挠头 🤔", "好像哪里不对劲，点我看看？")) 600 }
        "waiting" {
          # The conversation card already says so when visible; speak up only when it is collapsed.
          if ($liveConvCard.Visibility -ne $visVisible) {
            Pet-Say "waiting" "有问题在等你回答～点我跳过去 ❓" 120 -Force -Action { Focus-TargetApp $script:conv1AppId $script:conv1Entry }
          }
        }
      }
    }
    $script:prevSummaryState = $st
  }

  $sat = $null
  if ($d.ok) {
    $used = $null
    $has5h = -not ($null -ne $d.has5h -and -not [bool]$d.has5h)
    if ($has5h -and $null -ne $d.quota5h -and $null -ne $d.quota5h.usedPercent) { $used = [double]$d.quota5h.usedPercent }
    elseif ($null -ne $d.quotaWeekly -and $null -ne $d.quotaWeekly.usedPercent) { $used = [double]$d.quotaWeekly.usedPercent }
    elseif ($null -ne $d.percent) { $used = [double]$d.percent }
    if ($null -ne $used) { $sat = [Math]::Max(0.0, [Math]::Min(100.0, 100.0 - $used)) }
  }
  $harness = [string]$d.appType
  if ($harness -ne $script:satietyHarness) { $script:satietyHarness = $harness; $script:prevSatiety = $null }
  if ($script:ix.hunger -and $null -ne $sat -and $null -ne $script:prevSatiety -and ($sat - $script:prevSatiety) -ge 25) {
    $script:eatUntil = [DateTime]::UtcNow.AddMilliseconds(2800)
    Pet-Say "eat" (Pick @("🍖 额度刷新，吃饱啦！", "开饭咯～又有力气干活了 💪")) 300 -Force
  }
  $script:prevSatiety = $sat
  $script:satiety = $sat
  if ($script:ix.hunger -and $null -ne $sat) {
    $menuSatietyInfo.Header = "🍖 饱腹度 $([int][Math]::Round($sat))%（剩余额度）"
    $menuSatietyInfo.Visibility = $visVisible
  } else {
    $menuSatietyInfo.Visibility = $visCollapsed
  }
}

# ---- clipboard / drop helpers ----
$script:lastClipSeq = 0
$script:ownClipSeq = 0
$script:lastClipHash = 0
$script:pendingClipError = ""
function Set-ClipboardText([string]$text) {
  try { [System.Windows.Clipboard]::SetText($text) } catch { try { Set-Clipboard -Value $text } catch {} }
  if ($script:petDeskOk) {
    $script:ownClipSeq = [PetSense]::GetClipboardSequenceNumber()
    $script:lastClipSeq = $script:ownClipSeq
  }
}
function Get-AiTargetApp {
  if ($script:conv1AppId) {
    $lbl = if ($script:conv1Label) { $script:conv1Label } else { $script:conv1AppId }
    return @{ Id = $script:conv1AppId; Entry = $script:conv1Entry; Label = $lbl }
  }
  if ($script:lastAiFgApp) {
    $lbl = switch ($script:lastAiFgApp) { "agy" { "Antigravity" } "codex" { "Codex" } default { "Claude" } }
    return @{ Id = $script:lastAiFgApp; Entry = ""; Label = $lbl }
  }
  return $null
}
function Send-TextToAiApp([string]$text, [string]$what) {
  Set-ClipboardText $text
  $app = Get-AiTargetApp
  if ($null -ne $app) {
    Focus-TargetApp $app.Id $app.Entry
    Show-NoticeBubble "📋 $what已复制，在 $($app.Label) 里按 Ctrl+V 粘贴即可"
  } else {
    Show-NoticeBubble "📋 $what已复制到剪贴板，去 AI 会话里 Ctrl+V 粘贴即可"
  }
}

# ---- 10. clipboard error helper (pattern match stays on this machine) ----
$script:errStrong = @(
  'Traceback \(most recent call last\)',
  '(?m)^\s+at\s+\S.*:\d+(:\d+)?\)?\s*$',
  '(?m)^\s+at .+ in .+:line \d+',
  '(?m)^\s*File ".+", line \d+',
  '(?m)^\s*[A-Z]\w*(Error|Exception)(: |\s*$)',
  'panicked at',
  'npm ERR!', 'error TS\d{4}:', 'error CS\d{4}:', 'error\[E\d{4}\]',
  'Exception in thread "', 'Unhandled (exception|rejection)', 'Uncaught \w*(Error|Exception)',
  'Segmentation fault', 'fatal error:', '(?m)^FAILED \S+'
)
$script:errWeak = @(
  '\b[A-Z]\w*(Error|Exception): ',
  '(?i)\bfailed\b',
  '(?i)exit(ed)? (with )?code [1-9]',
  'ENOENT|EACCES|ECONNREFUSED|EADDRINUSE|ETIMEDOUT|EPERM',
  '(?m)^(error|Error|ERROR)[:\s]',
  '报错|错误|异常|失败'
)
function Test-LooksLikeError([string]$text) {
  if ([string]::IsNullOrWhiteSpace($text) -or $text.Length -lt 25 -or $text.Length -gt 40000) { return $false }
  $score = 0
  foreach ($p in $script:errStrong) { if ($text -cmatch $p) { $score += 2; break } }
  foreach ($p in $script:errWeak) { if ($text -cmatch $p) { $score += 1 } }
  return ($score -ge 2)
}
function Check-ClipboardForError {
  if (-not ($script:ix.clipboard -and $script:petDeskOk)) { return }
  $seq = [PetSense]::GetClipboardSequenceNumber()
  if ($seq -eq $script:lastClipSeq) { return }
  $script:lastClipSeq = $seq
  if ($seq -eq $script:ownClipSeq -or $script:dndActive -or $script:quietFullscreen -or $script:isPetHidden) { return }
  $text = $null
  try { if ([System.Windows.Clipboard]::ContainsText()) { $text = [System.Windows.Clipboard]::GetText() } } catch { return }
  if (-not (Test-LooksLikeError $text)) { return }
  $hash = $text.GetHashCode()
  if ($hash -eq $script:lastClipHash) { return }
  $script:lastClipHash = $hash
  $script:pendingClipError = $text
  Show-NoticeBubble "🐞 你复制了一段报错，点我整理成提问发给 AI" { Send-ClipErrorToAi } 12
}
function Send-ClipErrorToAi {
  $err = $script:pendingClipError
  if ([string]::IsNullOrWhiteSpace($err)) { return }
  if ($err.Length -gt 6000) { $err = $err.Substring(0, 6000) + "`n…（已截断）" }
  $prompt = "帮我分析下面这段报错：可能的原因是什么，该怎么修？`n`n``````n$($err.TrimEnd())`n``````"
  Send-TextToAiApp $prompt "提问"
}

# ---- 9. drop files on the pet ----
$script:dropPaths = @()
$script:dropDir = ""
$script:cmdCache = @{}
function Test-Cmd([string]$n) {
  if (-not $script:cmdCache.ContainsKey($n)) { $script:cmdCache[$n] = [bool](Get-Command $n -ErrorAction SilentlyContinue) }
  return $script:cmdCache[$n]
}
function Get-QuotedDir([string]$d) {
  $d = $d.TrimEnd('\')
  if ($d -match '^[A-Za-z]:$') { $d += '\.' }
  return "`"$d`""
}

$rootGrid.Add_DragEnter({
  param($s, $e)
  if ($e.Data.GetDataPresent([System.Windows.DataFormats]::FileDrop)) {
    $e.Effects = [System.Windows.DragDropEffects]::Copy
    $script:dragOverUntil = [DateTime]::UtcNow.AddSeconds(20)
    Sync-Engine
  } else {
    $e.Effects = [System.Windows.DragDropEffects]::None
  }
  $e.Handled = $true
})
$rootGrid.Add_DragOver({
  param($s, $e)
  $e.Effects = if ($e.Data.GetDataPresent([System.Windows.DataFormats]::FileDrop)) { [System.Windows.DragDropEffects]::Copy } else { [System.Windows.DragDropEffects]::None }
  $e.Handled = $true
})
$rootGrid.Add_DragLeave({ $script:dragOverUntil = [DateTime]::MinValue; Sync-Engine })
$rootGrid.Add_Drop({
  param($s, $e)
  $script:dragOverUntil = [DateTime]::MinValue
  $e.Handled = $true
  try {
    $paths = @($e.Data.GetData([System.Windows.DataFormats]::FileDrop))
    if ($paths.Count -eq 0 -or -not $paths[0]) { return }
    $script:dropPaths = $paths
    $first = [string]$paths[0]
    $script:dropDir = if (Test-Path -LiteralPath $first -PathType Container) { $first } else { Split-Path -Parent $first }
    $leaf = Split-Path -Leaf $first
    if ($leaf.Length -gt 26) { $leaf = $leaf.Substring(0, 25) + "…" }
    $dropTitle.Header = if ($paths.Count -gt 1) { "📦 收到 $($paths.Count) 个文件（$leaf 等）" } else { "📦 收到：$leaf" }
    $dropClaudeHere.Visibility = if (Test-Cmd "claude") { $visVisible } else { $visCollapsed }
    $dropVsCode.Visibility = if (Test-Cmd "code") { $visVisible } else { $visCollapsed }
    $script:pettedUntil = [DateTime]::UtcNow.AddMilliseconds(900)
    Sync-Engine
    $dropMenu.PlacementTarget = $petVisualContainer
    $dropMenu.Placement = [System.Windows.Controls.Primitives.PlacementMode]::MousePoint
    $dropMenu.IsOpen = $true
  } catch {}
})

$dropCopyPath.Add_Click({
  $parts = foreach ($p in $script:dropPaths) { if ([string]$p -match '\s') { "`"$p`"" } else { [string]$p } }
  Send-TextToAiApp ($parts -join " ") "$($script:dropPaths.Count) 个路径"
})
$dropClaudeHere.Add_Click({
  try {
    $q = Get-QuotedDir $script:dropDir
    if (Test-Cmd "wt") { Start-Process wt -ArgumentList "-d $q powershell -NoExit -Command claude" }
    else { Start-Process powershell -WorkingDirectory $script:dropDir -ArgumentList "-NoExit -Command claude" }
  } catch { Show-NoticeBubble "⚠️ 启动 Claude Code 失败" }
})
$dropTerminalHere.Add_Click({
  try {
    if (Test-Cmd "wt") { Start-Process wt -ArgumentList "-d $(Get-QuotedDir $script:dropDir)" }
    else { Start-Process powershell -WorkingDirectory $script:dropDir -ArgumentList "-NoExit" }
  } catch { Show-NoticeBubble "⚠️ 打开终端失败" }
})
$dropVsCode.Add_Click({
  try { Start-Process code -ArgumentList "`"$([string]$script:dropPaths[0])`"" -WindowStyle Hidden } catch { Show-NoticeBubble "⚠️ 打开 VS Code 失败" }
})
$dropReveal.Add_Click({
  try { Start-Process explorer.exe -ArgumentList "/select,`"$([string]$script:dropPaths[0])`"" } catch {}
})

# ---- timers ----
$ixFastTimer = New-Object System.Windows.Threading.DispatcherTimer
$ixFastTimer.Interval = [TimeSpan]::FromMilliseconds(1000)
$ixFastTimer.Add_Tick({
  if ($script:isPetHidden) { return }
  try { Update-TypingRhythm } catch {}
  try { Update-IdleYawn } catch {}
  try { Check-ClipboardForError } catch {}
  Sync-Engine
})
$ixAppTimer = New-Object System.Windows.Threading.DispatcherTimer
$ixAppTimer.Interval = [TimeSpan]::FromMilliseconds(2000)
$ixAppTimer.Add_Tick({
  if ($script:isPetHidden) { return }
  try { Update-ForegroundReaction } catch {}
  Sync-Engine
})
$ixSysTimer = New-Object System.Windows.Threading.DispatcherTimer
$ixSysTimer.Interval = [TimeSpan]::FromMilliseconds(5000)
$ixSysTimer.Add_Tick({
  if ($script:isPetHidden) { return }
  Update-DpiScale
  try { Update-SystemSense } catch {}
  Sync-Engine
})

# Push everything the per-frame engine reads. Called after any low-frequency change (summary, sensors,
# menus, hover, drop); a few dozen property sets, so it is cheap at these rates.
function Sync-Engine {
  $e = $script:engine
  if ($null -eq $e) { return }
  try {
    $e.PetState = [string]$script:petState
    $e.Worried = ($script:petMood -eq "worried")
    $e.Dnd = [bool]$script:dndActive
    $e.PettedUntil = $script:pettedUntil
    $e.StretchUntil = $script:stretchUntil
    $e.DoneJumpUntil = $script:doneJumpUntil
    $e.IsConvWaiting = [bool]$script:isConvWaiting
    $e.WaitAccent = [string](Get-HarnessStyle $script:conv1AppId).Accent
    $e.SessionAction = [string]$script:sessionAction
    $e.TypingLevel = [int]$script:typingLevel
    $e.CpuHot = [bool]$script:cpuHot
    $e.LowBattery = [bool]$script:lowBattery
    $e.FocusApp = [bool]$script:focusApp
    $e.QuietFullscreen = [bool]$script:quietFullscreen
    $e.IsHovered = [bool]$script:isHovered
    $e.RoamActive = [bool]$script:roamActive
    $e.Satiety = if ($null -eq $script:satiety) { [double]::NaN } else { [double]$script:satiety }
    $e.YawnUntil = $script:yawnUntil
    $e.EatUntil = $script:eatUntil
    $e.DragOverUntil = $script:dragOverUntil
    $e.ChargeFlashUntil = $script:chargeFlashUntil
    $e.Hidden = [bool]$script:isPetHidden
    $e.ClickThrough = [bool]$script:clickThrough
    $e.DpiScale = [double]$script:dpiScale
    $e.EyeFollow = [bool]$script:ix.eyeFollow
    $e.Chase = [bool]$script:ix.chase
    $e.Wander = [bool]$script:ix.wander
    $e.Session = [bool]$script:ix.session
    $e.Typing = [bool]$script:ix.typing
    $e.SystemSense = [bool]$script:ix.system
    $e.Hunger = [bool]$script:ix.hunger
    $e.CustomFacing = [string](Get-CustomFacing)
  } catch {}
}

function Start-PetEngine {
  $e = $script:engine
  if ($null -eq $e) { return }
  $e.SelfHwnd = $script:selfHwnd
  $e.Port = $Port
  $e.OnSummary = [Action[string]]{ param($s) Apply-PetSummary $s }
  $e.OnDragEnd = [Action[bool]]{
    param($moved)
    $script:isDragging = $false
    if ($moved) { Send-PetMoved } else { Handle-PetClickRelease }
  }
  $e.OnVisibility = [Action[bool]]{ param($h) Set-PetVisibility $h }
  Sync-Engine
  $e.Start()
  $e.StartVisibilityPoll($Port)
}

function Start-DesktopInteractions {
  Load-InteractionSettings
  Build-InteractionMenu
  Update-DpiScale
  if ($script:petDeskOk) {
    $script:lastClipSeq = [PetSense]::GetClipboardSequenceNumber() # don't react to whatever was copied before start
    $null = [PetSense]::SampleCpu()
    if ($script:ix.typing) { [PetSense]::StartKeyCounter() }
  } else {
    $script:ix.roam = $false
  }
  $ixFastTimer.Start()
  $ixAppTimer.Start()
  $ixSysTimer.Start()
  if ($script:ix.roam) { Enter-RoamMode }
  Update-InteractionMenu
}

$script:selfHwnd = [IntPtr]::Zero
$vdTimer = New-Object System.Windows.Threading.DispatcherTimer
$vdTimer.Interval = [TimeSpan]::FromMilliseconds(350)
$vdTimer.Add_Tick({
  if ($script:isPetHidden) { return }
  if ($script:selfHwnd -ne [IntPtr]::Zero -and -not [VdHelper]::IsOnCurrentDesktop($script:selfHwnd)) {
    $moved = [VdHelper]::MoveToForegroundDesktop($script:selfHwnd)
    if (-not $moved -or -not [VdHelper]::IsOnCurrentDesktop($script:selfHwnd)) {
      $window.Hide()
      $window.Show()
    }
    $window.Topmost = $true
  }
})

$window.Add_Loaded({
  $script:selfHwnd = (New-Object System.Windows.Interop.WindowInteropHelper($window)).Handle
  [Win32Focus]::MakeUnownedToolWindow($script:selfHwnd)
  $vdTimer.Start()
  try { Start-DesktopInteractions } catch {}
  Update-PetSummary
  try { Start-PetEngine } catch {}
})
$null = $window.ShowDialog()
