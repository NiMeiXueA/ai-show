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
  <Grid Background="#01000000" Cursor="Hand" x:Name="RootGrid">
    <Grid.ContextMenu>
      <ContextMenu x:Name="PetContextMenu" Background="#141923" BorderBrush="#334155" BorderThickness="1" Padding="4">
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
                  <Border x:Name="ItemBg" Background="Transparent" CornerRadius="6" Padding="{TemplateBinding Padding}">
                    <ContentPresenter ContentSource="Header" VerticalAlignment="Center"/>
                  </Border>
                  <ControlTemplate.Triggers>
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
        <MenuItem x:Name="MenuJumpWaiting" Header="💬 跳到等待中的会话" Visibility="Collapsed"/>
        <MenuItem x:Name="MenuGrowthInfo" Header="🐾 已陪伴 1 天 · 今日摸头 0 次" IsEnabled="False" Foreground="#94A3B8"/>
        <MenuItem x:Name="MenuDndInfo" Header="🌙 勿扰中" IsEnabled="False" Foreground="#FBBF24" Visibility="Collapsed"/>
        <Separator/>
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

      <!-- Preheat / Status Notice Bubble -->
      <Border x:Name="NoticeBubble" Margin="0,0,0,4" CornerRadius="12" BorderThickness="1.4" Padding="10,6"
              MaxWidth="258" HorizontalAlignment="Center" Background="#F20F172A" BorderBrush="#CC38BDF8"
              Visibility="Collapsed" Cursor="Hand" ToolTip="点击关闭">
        <Border.Effect>
          <DropShadowEffect Color="#0F172A" BlurRadius="10" ShadowDepth="1" Opacity="0.6"/>
        </Border.Effect>
        <TextBlock x:Name="NoticeText" Text="" Foreground="#F1F5F9" FontSize="10.5" FontWeight="SemiBold"
                   TextWrapping="Wrap" TextAlignment="Center"/>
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
        <Image x:Name="CustomPetImage" Width="110" Height="104" Stretch="Uniform"
               Visibility="Collapsed" RenderOptions.BitmapScalingMode="HighQuality"/>

        <!-- Cute Cyber Cat Vector -->
        <Canvas Width="120" Height="106" x:Name="CatCanvas">

        <!-- Tail -->
        <Path StrokeThickness="7" StrokeStartLineCap="Round" StrokeEndLineCap="Round"
              Data="M 84,84 C 102,82 108,64 96,56 C 90,52 87,58 92,63 C 96,67 93,76 82,78">
          <Path.Stroke>
            <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
              <GradientStop Color="#38BDF8" Offset="0"/>
              <GradientStop Color="#8B5CF6" Offset="1"/>
            </LinearGradientBrush>
          </Path.Stroke>
        </Path>

        <!-- Left Ear -->
        <Canvas x:Name="LeftEarGroup" Width="120" Height="106">
          <Canvas.RenderTransform>
            <RotateTransform x:Name="LeftEarRotate" Angle="0" CenterX="36" CenterY="38"/>
          </Canvas.RenderTransform>
          <Polygon Points="30,42 24,15 48,29" Stroke="#1E1B4B" StrokeThickness="2.2" StrokeLineJoin="Round">
            <Polygon.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
                <GradientStop Color="#38BDF8" Offset="0"/>
                <GradientStop Color="#6366F1" Offset="1"/>
              </LinearGradientBrush>
            </Polygon.Fill>
          </Polygon>
          <Polygon Points="31,37 28,22 42,30" Fill="#FDA4AF" Opacity="0.85"/>
        </Canvas>

        <!-- Right Ear -->
        <Canvas x:Name="RightEarGroup" Width="120" Height="106">
          <Canvas.RenderTransform>
            <RotateTransform x:Name="RightEarRotate" Angle="0" CenterX="84" CenterY="38"/>
          </Canvas.RenderTransform>
          <Polygon Points="90,42 96,15 72,29" Stroke="#1E1B4B" StrokeThickness="2.2" StrokeLineJoin="Round">
            <Polygon.Fill>
              <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
                <GradientStop Color="#38BDF8" Offset="0"/>
                <GradientStop Color="#6366F1" Offset="1"/>
              </LinearGradientBrush>
            </Polygon.Fill>
          </Polygon>
          <Polygon Points="89,37 92,22 78,30" Fill="#FDA4AF" Opacity="0.85"/>
        </Canvas>

        <!-- Body -->
        <Ellipse Canvas.Left="32" Canvas.Top="54" Width="56" Height="46" Stroke="#1E1B4B" StrokeThickness="2.2">
          <Ellipse.Fill>
            <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
              <GradientStop Color="#38BDF8" Offset="0"/>
              <GradientStop Color="#6366F1" Offset="0.55"/>
              <GradientStop Color="#8B5CF6" Offset="1"/>
            </LinearGradientBrush>
          </Ellipse.Fill>
        </Ellipse>
        <Ellipse Canvas.Left="44" Canvas.Top="66" Width="32" Height="28" Fill="#E0F2FE" Opacity="0.92"/>

        <!-- Head -->
        <Ellipse Canvas.Left="28" Canvas.Top="21" Width="64" Height="52" Stroke="#1E1B4B" StrokeThickness="2.2">
          <Ellipse.Fill>
            <LinearGradientBrush StartPoint="0,0" EndPoint="1,1">
              <GradientStop Color="#38BDF8" Offset="0"/>
              <GradientStop Color="#6366F1" Offset="0.6"/>
              <GradientStop Color="#8B5CF6" Offset="1"/>
            </LinearGradientBrush>
          </Ellipse.Fill>
        </Ellipse>

        <!-- Forehead Gem -->
        <Rectangle x:Name="ForeheadGem" Canvas.Left="52" Canvas.Top="26" Width="16" Height="5" RadiusX="2.5" RadiusY="2.5" Fill="#22D3EE"/>

        <!-- Eyes -->
        <Canvas x:Name="LeftEyeGroup" Canvas.Left="40.5" Canvas.Top="40.5" Width="11" Height="13">
          <Canvas.RenderTransform>
            <ScaleTransform x:Name="LeftEyeScale" ScaleX="1" ScaleY="1" CenterX="5.5" CenterY="6.5"/>
          </Canvas.RenderTransform>
          <Ellipse x:Name="LeftEye" Width="11" Height="13" Fill="#0F172A"/>
          <Ellipse Canvas.Left="1.5" Canvas.Top="2" Width="4.2" Height="4.2" Fill="#FFFFFF"/>
          <Ellipse Canvas.Left="6" Canvas.Top="7" Width="2" Height="2" Fill="#38BDF8"/>
        </Canvas>
        <TextBlock x:Name="LeftEyeX" Canvas.Left="39" Canvas.Top="35" Text="×" Foreground="#0F172A" FontSize="17" FontWeight="Bold" Visibility="Collapsed"/>

        <Canvas x:Name="RightEyeGroup" Canvas.Left="68.5" Canvas.Top="40.5" Width="11" Height="13">
          <Canvas.RenderTransform>
            <ScaleTransform x:Name="RightEyeScale" ScaleX="1" ScaleY="1" CenterX="5.5" CenterY="6.5"/>
          </Canvas.RenderTransform>
          <Ellipse x:Name="RightEye" Width="11" Height="13" Fill="#0F172A"/>
          <Ellipse Canvas.Left="1.5" Canvas.Top="2" Width="4.2" Height="4.2" Fill="#FFFFFF"/>
          <Ellipse Canvas.Left="6" Canvas.Top="7" Width="2" Height="2" Fill="#38BDF8"/>
        </Canvas>
        <TextBlock x:Name="RightEyeX" Canvas.Left="67" Canvas.Top="35" Text="×" Foreground="#0F172A" FontSize="17" FontWeight="Bold" Visibility="Collapsed"/>

        <!-- Blush -->
        <Ellipse Canvas.Left="31.5" Canvas.Top="50.5" Width="9" Height="5" Fill="#FDA4AF" Opacity="0.65"/>
        <Ellipse Canvas.Left="79.5" Canvas.Top="50.5" Width="9" Height="5" Fill="#FDA4AF" Opacity="0.65"/>

        <!-- Sweat Drop (worried mood) -->
        <Path x:Name="SweatDrop" Canvas.Left="84" Canvas.Top="33" Data="M 4,0 C 4,0 8,6 8,9 A 4,4 0 1 1 0,9 C 0,6 4,0 4,0 Z"
              Fill="#38BDF8" Stroke="#0284C7" StrokeThickness="1" Visibility="Collapsed"/>

        <!-- Nose & Smile -->
        <Polygon Points="58,51 62,51 60,53.5" Fill="#F472B6"/>
        <Path Stroke="#0F172A" StrokeThickness="1.8" StrokeStartLineCap="Round" StrokeEndLineCap="Round"
              Data="M 54,55 Q 57,58 60,54.5 Q 63,58 66,55"/>

        <!-- Paws -->
        <Ellipse x:Name="LeftPaw" Canvas.Left="36" Canvas.Top="90" Width="14" Height="10" Fill="#E0F2FE" Stroke="#1E1B4B" StrokeThickness="1.8">
          <Ellipse.RenderTransform>
            <TranslateTransform x:Name="LeftPawTrans" Y="0"/>
          </Ellipse.RenderTransform>
        </Ellipse>
        <Ellipse x:Name="RightPaw" Canvas.Left="70" Canvas.Top="90" Width="14" Height="10" Fill="#E0F2FE" Stroke="#1E1B4B" StrokeThickness="1.8">
          <Ellipse.RenderTransform>
            <TranslateTransform x:Name="RightPawTrans" Y="0"/>
          </Ellipse.RenderTransform>
        </Ellipse>

        <!-- State Overlays -->
        <Border x:Name="WaitBadge" Canvas.Left="51" Canvas.Top="-2" Width="18" Height="18" CornerRadius="9"
                Background="#F59E0B" BorderBrush="#FEF3C7" BorderThickness="1.5" Visibility="Collapsed">
          <TextBlock Text="!" Foreground="#0F172A" FontSize="12" FontWeight="ExtraBold" HorizontalAlignment="Center" VerticalAlignment="Center"/>
        </Border>
        <TextBlock x:Name="SleepZzz" Canvas.Left="78" Canvas.Top="4" Text="Zzz" Foreground="#93C5FD" FontSize="12" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="Sparkles" Canvas.Left="16" Canvas.Top="2" Text="✦      ✧" Foreground="#FDE047" FontSize="13" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="PettedHearts" Canvas.Left="36" Canvas.Top="0" Text="♥   ♥" Foreground="#FB7185" FontSize="14" FontWeight="Bold" Visibility="Collapsed"/>
        <TextBlock x:Name="EmptyBowl" Canvas.Left="52" Canvas.Top="86" Text="🥣" FontSize="14" Visibility="Collapsed"/>
        <TextBlock x:Name="DndMoon" Canvas.Left="96" Canvas.Top="86" Text="🌙" FontSize="12" Visibility="Collapsed"/>
      </Canvas>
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
$noticeText = $window.FindName("NoticeText")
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
$script:pettedUntil = [DateTime]::MinValue
$script:stretchUntil = [DateTime]::MinValue
$script:doneJumpUntil = [DateTime]::MinValue
$script:lastDoneId = ""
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

function Set-AutoHideState([bool]$hide) {
  if ($hide -and ($script:snapEdge -ne "left" -and $script:snapEdge -ne "right")) {
    $hide = $false
  }
  if ($script:isAutoHidden -eq $hide) { return }
  $wa = Get-CurrentWorkAreaDIPs
  $w = if ($window.ActualWidth -gt 0) { $window.ActualWidth } else { $window.Width }
  $script:isAutoHidden = $hide
  if ($hide) {
    $script:savedNormalLeft = $window.Left
    $quotaPillBorder.Visibility = [System.Windows.Visibility]::Collapsed
    $liveConvCard.Visibility = [System.Windows.Visibility]::Collapsed
    if ($script:snapEdge -eq "left") {
      $window.Left = $wa.Left - ($w * 0.5) - 24
    } else {
      $window.Left = $wa.Right - ($w * 0.5) + 24
    }
  } else {
    $quotaPillBorder.Visibility = [System.Windows.Visibility]::Visible
    $liveConvCard.Visibility = [System.Windows.Visibility]::Visible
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
  $script:hoverOutTimer.Stop()
  if ($script:isAutoHidden) {
    $script:hoverInTimer.Start()
  }
})

$rootGrid.Add_MouseLeave({
  $script:isHovered = $false
  $script:hoverInTimer.Stop()
  if ($script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right")) {
    $script:hoverOutTimer.Start()
  }
})

$window.Add_LocationChanged({
  if (-not $script:isDragging) { return }
  $now = [DateTime]::UtcNow
  if (($now - $script:lastMoveSentAt).TotalMilliseconds -ge 20) {
    $script:lastMoveSentAt = $now
    Send-PetMoved
  }
})

function Invoke-BridgeWithRect([string]$route) {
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

$rootGrid.Add_MouseLeftButtonDown({
  param($s, $e)
  $script:downPos = [System.Windows.Point]::new($window.Left, $window.Top)
  $script:isDragging = $true
  try { $window.DragMove() } catch {}
  $script:isDragging = $false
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
  } else {
    Snap-ToNearestEdge
    Send-PetMoved
    if ($script:autoHideEnabled -and ($script:snapEdge -eq "left" -or $script:snapEdge -eq "right") -and (-not $script:isHovered)) {
      $script:hoverOutTimer.Start()
    }
  }
})

# State-driven animation timer (40ms)
$animTimer = New-Object System.Windows.Threading.DispatcherTimer
$animTimer.Interval = [TimeSpan]::FromMilliseconds(40)
$script:tick = 0
$animTimer.Add_Tick({
  $script:tick += 0.08
  $nowUtc = [DateTime]::UtcNow
  $effState = if ($nowUtc -lt $script:pettedUntil) { "petted" } else { $script:petState }

  # Reset per-frame defaults
  $catScale.ScaleX = 1.0
  $catScale.ScaleY = 1.0
  $leftEarRotate.Angle = 0
  $rightEarRotate.Angle = 0
  $leftPawTrans.Y = 0
  $rightPawTrans.Y = 0
  $leftEyeScale.ScaleY = 1.0
  $rightEyeScale.ScaleY = 1.0
  $leftEyeGroup.Visibility = [System.Windows.Visibility]::Visible
  $rightEyeGroup.Visibility = [System.Windows.Visibility]::Visible
  $leftEyeX.Visibility = [System.Windows.Visibility]::Collapsed
  $rightEyeX.Visibility = [System.Windows.Visibility]::Collapsed
  $waitBadge.Visibility = [System.Windows.Visibility]::Collapsed
  $sleepZzz.Visibility = [System.Windows.Visibility]::Collapsed
  $sparkles.Visibility = [System.Windows.Visibility]::Collapsed
  $pettedHearts.Visibility = [System.Windows.Visibility]::Collapsed
  $emptyBowl.Visibility = [System.Windows.Visibility]::Collapsed

  $sweatDrop.Visibility = if ($script:petMood -eq "worried") { [System.Windows.Visibility]::Visible } else { [System.Windows.Visibility]::Collapsed }
  $dndMoon.Visibility = if ($script:dndActive) { [System.Windows.Visibility]::Visible } else { [System.Windows.Visibility]::Collapsed }

  switch ($effState) {
    "petted" {
      $floatTransform.Y = [Math]::Sin($script:tick * 1.5) * 2.5
      $leftEyeScale.ScaleY = 0.22
      $rightEyeScale.ScaleY = 0.22
      $pettedHearts.Visibility = [System.Windows.Visibility]::Visible
      [System.Windows.Controls.Canvas]::SetTop($pettedHearts, -4 - ([Math]::Sin($script:tick * 2.0) * 4))
    }
    "waiting" {
      $floatTransform.Y = [Math]::Sin($script:tick * 2.4) * 4.5
      $waitBadge.Visibility = [System.Windows.Visibility]::Visible
      if (-not $script:dndActive) {
        $c1St = Get-HarnessStyle $script:conv1AppId
        $flash = (([int]($script:tick * 4)) % 2) -eq 0
        $foreheadGem.Fill = $brushConverter.ConvertFromString($(if ($flash) { $c1St.Accent } else { "#FFFFFF" }))
      }
    }
    "error" {
      $floatTransform.Y = 0
      $leftEyeGroup.Visibility = [System.Windows.Visibility]::Collapsed
      $rightEyeGroup.Visibility = [System.Windows.Visibility]::Collapsed
      $leftEyeX.Visibility = [System.Windows.Visibility]::Visible
      $rightEyeX.Visibility = [System.Windows.Visibility]::Visible
      $foreheadGem.Fill = $brushConverter.ConvertFromString("#F43F5E")
    }
    "done" {
      $jumpY = if ($nowUtc -lt $script:doneJumpUntil) { -10.0 * [Math]::Abs([Math]::Sin($script:tick * 3.0)) } else { [Math]::Sin($script:tick) * 3.0 }
      $floatTransform.Y = $jumpY
      $leftEyeScale.ScaleY = 0.22
      $rightEyeScale.ScaleY = 0.22
      if (-not $script:dndActive) {
        $sparkles.Visibility = [System.Windows.Visibility]::Visible
      }
    }
    "working" {
      $floatTransform.Y = [Math]::Sin($script:tick * 2.0) * 3.5
      $leftPawTrans.Y = [Math]::Sin($script:tick * 4.0) * 3.5
      $rightPawTrans.Y = -[Math]::Sin($script:tick * 4.0) * 3.5
    }
    "hungry" {
      $floatTransform.Y = [Math]::Sin($script:tick * 0.8) * 1.75
      $leftEarRotate.Angle = -28
      $rightEarRotate.Angle = 28
      if (([int]($script:tick * 0.5)) % 4 -eq 0) {
        $emptyBowl.Visibility = [System.Windows.Visibility]::Visible
      }
    }
    "sleeping" {
      $floatTransform.Y = 1.5
      $leftEyeScale.ScaleY = 0.12
      $rightEyeScale.ScaleY = 0.12
      $b = 1.0 + 0.03 * [Math]::Sin($script:tick * 0.45)
      $catScale.ScaleX = $b
      $catScale.ScaleY = $b
      $sleepZzz.Visibility = [System.Windows.Visibility]::Visible
      [System.Windows.Controls.Canvas]::SetTop($sleepZzz, 2 - (([Math]::Sin($script:tick * 0.5) + 1) * 4))
    }
    default {
      # idle (+ wake-up stretch + random blink every 4-7s)
      $floatTransform.Y = [Math]::Sin($script:tick) * 3.5
      if ($nowUtc -lt $script:stretchUntil) {
        $catScale.ScaleX = 0.93
        $catScale.ScaleY = 1.12
      } else {
        if ($nowUtc -ge $script:nextBlinkAt) {
          $script:blinkEndAt = $nowUtc.AddMilliseconds(150)
          $script:nextBlinkAt = $nowUtc.AddMilliseconds((Get-Random -Minimum 4000 -Maximum 7000))
        }
        if ($nowUtc -lt $script:blinkEndAt) {
          $leftEyeScale.ScaleY = 0.1
          $rightEyeScale.ScaleY = 0.1
        }
      }
    }
  }

  if ($script:isConvWaiting -and (-not $script:dndActive)) {
    $pulse = 0.42 + 0.43 * (0.5 + 0.5 * [Math]::Sin($script:tick * 1.8))
    $convCardGlow.Opacity = $pulse
    $convCardGlow.BlurRadius = 18
  } else {
    $convCardGlow.Opacity = 0.25
    $convCardGlow.BlurRadius = 12
  }
})
$animTimer.Start()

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
}

function Show-NoticeBubble([string]$text) {
  Hide-NoticeBubble
  $noticeText.Text = $text
  if ($text.StartsWith("⚠️")) {
    $noticeBubble.BorderBrush = $brushConverter.ConvertFromString("#CCF59E0B")
  } else {
    $noticeBubble.BorderBrush = $brushConverter.ConvertFromString("#CC38BDF8")
  }
  $noticeBubble.Opacity = 1.0
  $noticeBubble.Visibility = [System.Windows.Visibility]::Visible

  $t = New-Object System.Windows.Threading.DispatcherTimer
  $t.Interval = [TimeSpan]::FromSeconds(5.5)
  $t.Add_Tick({
    $script:noticeTimer.Stop()
    $script:noticeTimer = $null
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
  Hide-NoticeBubble
})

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

function Update-PetSummary {
  try {
    $fg = Get-ForegroundHarness
    $idleSec = [Win32Focus]::GetIdleSeconds()
    $qns = [Win32Focus]::GetNotificationState()
    $url = "http://127.0.0.1:$Port/pet-summary?idleSec=$idleSec&qns=$qns"
    if ($fg) { $url += "&fg=$fg" }
    $json = $httpClient.GetStringAsync($url).GetAwaiter().GetResult()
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
    }
    if ($d.petState) {
      $newState = [string]$d.petState
      if ($script:prevPetState -eq "sleeping" -and $newState -eq "idle") {
        $script:stretchUntil = [DateTime]::UtcNow.AddMilliseconds(600)
      }
      if ($newState -ne $script:petState) {
        $script:petState = $newState
        Apply-CustomPetStateFrames $newState
      }
      $script:prevPetState = $newState
    }
    $script:petMood = if ($d.petMood) { [string]$d.petMood } else { "" }
    $script:dndActive = ($null -ne $d.dnd -and [bool]$d.dnd.active)

    if ($null -ne $d.doneEvent -and $d.doneEvent.id -and ([string]$d.doneEvent.id -ne $script:lastDoneId)) {
      $script:lastDoneId = [string]$d.doneEvent.id
      $script:doneJumpUntil = [DateTime]::UtcNow.AddMilliseconds($(if ($script:dndActive) { 2000 } else { 900 }))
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
      $urgent = ($script:petState -eq "waiting" -or $script:petState -eq "error") -and (-not $script:dndActive)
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
  } catch {}
}

$dataTimer = New-Object System.Windows.Threading.DispatcherTimer
$dataTimer.Interval = [TimeSpan]::FromMilliseconds(1500)
$dataTimer.Add_Tick({
  if (-not $script:isPetHidden) {
    Update-PetSummary
  }
})
$dataTimer.Start()

$visTimer = New-Object System.Windows.Threading.DispatcherTimer
$visTimer.Interval = [TimeSpan]::FromMilliseconds(80)
$visTimer.Add_Tick({
  try {
    $json = $httpClient.GetStringAsync("http://127.0.0.1:$Port/pet-visibility").GetAwaiter().GetResult()
    $v = $json | ConvertFrom-Json
    if ($null -ne $v.hidden) {
      Set-PetVisibility ([bool]$v.hidden)
    }
  } catch {}
})
$visTimer.Start()

# Load / hot-reload custom pet frames if configured (supports multi-state with idle fallback)
$script:customFrames = @()
$script:customStateFrames = @{}
$script:customStateFps = @{}
$script:customIdleFps = 7
$script:frameIndex = 0
$script:spriteTimer = $null
$script:lastPetConfigVersion = -1

function Read-BitmapFrames($paths) {
  $list = @()
  if (-not $paths) { return $list }
  foreach ($fp in $paths) {
    if ($fp -and (Test-Path $fp)) {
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
  return $list
}

function Apply-CustomPetStateFrames([string]$st) {
  if ($script:customStateFrames.Count -eq 0) { return }
  $frames = $null
  $fps = $script:customIdleFps
  if ($st -and $script:customStateFrames.ContainsKey($st) -and $script:customStateFrames[$st].Count -gt 0) {
    $frames = $script:customStateFrames[$st]
    if ($script:customStateFps.ContainsKey($st)) { $fps = $script:customStateFps[$st] }
  } elseif ($script:customStateFrames.ContainsKey("idle")) {
    $frames = $script:customStateFrames["idle"]
  }
  if ($null -eq $frames -or $frames.Count -eq 0) { return }

  $script:customFrames = $frames
  $script:frameIndex = 0
  $customPetImage.Source = $script:customFrames[0]
  if ($null -ne $script:spriteTimer) {
    $script:spriteTimer.Stop()
    $script:spriteTimer = $null
  }
  if ($script:customFrames.Count -gt 1) {
    $t = New-Object System.Windows.Threading.DispatcherTimer
    $t.Interval = [TimeSpan]::FromMilliseconds([Math]::Max(60, [int](1000 / [Math]::Max(1, $fps))))
    $t.Add_Tick({
      if ($script:customFrames.Count -gt 0) {
        $script:frameIndex = ($script:frameIndex + 1) % $script:customFrames.Count
        $customPetImage.Source = $script:customFrames[$script:frameIndex]
      }
    })
    $t.Start()
    $script:spriteTimer = $t
  }
}

function Load-CustomPetConfig {
  if ($null -ne $script:spriteTimer) {
    $script:spriteTimer.Stop()
    $script:spriteTimer = $null
  }
  $script:customFrames = @()
  $script:customStateFrames = @{}
  $script:customStateFps = @{}
  $script:customIdleFps = 7
  $script:frameIndex = 0

  if ($PetConfigPath -and (Test-Path $PetConfigPath)) {
    try {
      $petCfg = Get-Content -Raw -Encoding UTF8 $PetConfigPath | ConvertFrom-Json
      if ($petCfg.mode -eq "custom") {
        if ($petCfg.fps -and $petCfg.fps -gt 0) { $script:customIdleFps = [int]$petCfg.fps }
        $idleFrames = Read-BitmapFrames $petCfg.framePaths
        if ($idleFrames.Count -gt 0) {
          $script:customStateFrames["idle"] = $idleFrames
          $script:customStateFps["idle"] = $script:customIdleFps
        }
        if ($null -ne $petCfg.states) {
          foreach ($prop in $petCfg.states.PSObject.Properties) {
            $stName = $prop.Name
            $stVal = $prop.Value
            $stFrames = Read-BitmapFrames $stVal.framePaths
            if ($stFrames.Count -gt 0) {
              $script:customStateFrames[$stName] = $stFrames
              $script:customStateFps[$stName] = if ($stVal.fps -and $stVal.fps -gt 0) { [int]$stVal.fps } else { $script:customIdleFps }
            }
          }
        }
      }
    } catch {}
  }

  if ($script:customStateFrames.Count -gt 0) {
    $catCanvas.Visibility = [System.Windows.Visibility]::Collapsed
    $customPetImage.Visibility = [System.Windows.Visibility]::Visible
    Apply-CustomPetStateFrames $script:petState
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
  Update-ClickThroughMenu
  $on = if ($script:clickThrough) { "1" } else { "0" }
  Invoke-BridgeSimple "set-click-through?on=$on"
})

$ctTimer = New-Object System.Windows.Threading.DispatcherTimer
$ctTimer.Interval = [TimeSpan]::FromMilliseconds(50)
$ctTimer.Add_Tick({
  if ($script:selfHwnd -eq [IntPtr]::Zero -or $script:isPetHidden) { return }
  $ctrl = [Win32Focus]::IsCtrlDown()
  $menuOpen = ($null -ne $petContextMenu -and $petContextMenu.IsOpen)
  $want = $script:clickThrough -and (-not $ctrl) -and (-not $script:isDragging) -and (-not $menuOpen)
  if ($want -ne $script:clickThroughApplied) {
    [Win32Focus]::SetClickThrough($script:selfHwnd, $want)
    $script:clickThroughApplied = $want
  }
  $over = $want -and [Win32Focus]::IsCursorOverWindow($script:selfHwnd)
  $target = if ($over) { 0.22 } else { 1.0 }
  $cur = $window.Opacity
  if ([Math]::Abs($cur - $target) -gt 0.01) {
    if ($target -lt $cur) { $window.Opacity = [Math]::Max($target, $cur - 0.12) }
    else { $window.Opacity = [Math]::Min($target, $cur + 0.2) }
  }
})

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
  if ($null -ne $script:waitTray) {
    $script:waitTray.Visible = $false
    $script:waitTray.Dispose()
  }
})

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
  $ctTimer.Start()
  Update-PetSummary
})
$null = $window.ShowDialog()
