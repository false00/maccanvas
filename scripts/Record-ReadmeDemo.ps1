#Requires -Version 7
<#
Records the README demo GIF (docs/images/demo-dark.gif and demo-light.gif) from a
MacCanvas window that is connected to a Mac in High Performance mode.

Storyboard (real time, encoded at 2x speed): scroll a browser on the left half of the
Mac screen, click into a Notes window on the right half, paste an image copied on
Windows with Ctrl+V, open Mission Control from the toolbar, click the Terminal space,
and type `echo Hello World!`.

Mac setup: a browser on the left half showing a long, public page scrolled near the top;
an empty Notes note in its own window on the right half; desktop icons hidden; and a
cleared full-screen Terminal space just right of the Desktop space. Requires Python
with Pillow and ffmpeg on PATH.

Workflow (the script sends real mouse and keyboard input, so stay hands-off):
  1. -Preview saves preview.png with markers where it will scroll, click, and paste.
     Add -ProbeMissionControl to also check where the Terminal-space click lands.
  2. -Theme dark or -Theme light records a take. Light temporarily switches Windows
     to light mode. The window, sidebar, input settings, and theme are restored after.
  3. Review the keyframes, optionally add "end", "hold", "blur", or "patches" to the
     take's JSON (see render_readme_demo.py), re-render, and copy the GIF into
     docs/images.

-DryRun only reads the window and captures a short clip with synthetic overlay events.
It sends no input and changes no window, theme, clipboard, or app setting.
#>
[CmdletBinding()]
param(
    [ValidateSet('dark', 'light')][string]$Theme = 'dark',
    [string]$OutputDirectory = (Join-Path ([IO.Path]::GetTempPath()) 'maccanvas-readme-demo'),
    [switch]$DryRun,
    [switch]$Preview,
    [switch]$ProbeMissionControl,
    [int]$DurationMs = 13600,
    [int]$IntervalMs = 80
)

$ErrorActionPreference = 'Stop'
$work = $OutputDirectory
$null = New-Item -ItemType Directory -Force -Path $work
$card = Join-Path $work 'clipboard-card.png'
$name = if ($DryRun) { 'dryrun' } else { "take-$Theme" }
$rawPath = Join-Path $work "$name.bgra"
$metaPath = Join-Path $work "$name.json"

Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class DemoWin {
    [StructLayout(LayoutKind.Sequential)] public struct RECT { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)] public struct POINT { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)] public struct WINDOWPLACEMENT { public int length, flags, showCmd; public POINT min, max; public RECT normal; }
    [DllImport("user32.dll")] public static extern bool GetWindowPlacement(IntPtr h, ref WINDOWPLACEMENT p);
    [DllImport("user32.dll")] public static extern bool SetWindowPlacement(IntPtr h, ref WINDOWPLACEMENT p);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr h);
    [StructLayout(LayoutKind.Sequential)] struct MOUSEINPUT { public int dx, dy; public uint data, flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Sequential)] struct KEYBDINPUT { public ushort vk, scan; public uint flags, time; public IntPtr extra; }
    [StructLayout(LayoutKind.Explicit)] struct UNION { [FieldOffset(0)] public MOUSEINPUT mi; [FieldOffset(0)] public KEYBDINPUT ki; }
    [StructLayout(LayoutKind.Sequential)] struct INPUT { public uint type; public UNION u; }
    [DllImport("user32.dll")] static extern uint SendInput(uint count, INPUT[] inputs, int size);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint type);
    [DllImport("user32.dll")] public static extern IntPtr SetProcessDpiAwarenessContext(IntPtr value);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int command);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr h);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr dc, uint flags);
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern IntPtr WindowFromPoint(POINT p);
    [DllImport("user32.dll")] public static extern IntPtr GetAncestor(IntPtr h, uint flags);
    [DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint action, uint param, ref RECT r, uint ini);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, string l, uint flags, uint timeout, out IntPtr result);
    [DllImport("dwmapi.dll")] public static extern int DwmGetWindowAttribute(IntPtr h, uint attribute, out RECT r, int size);
    [DllImport("dwmapi.dll")] public static extern int DwmSetWindowAttribute(IntPtr h, uint attribute, ref int value, int size);
    delegate bool EnumProc(IntPtr h, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr data);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder text, int max);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    public static IntPtr Find() {
        IntPtr found = IntPtr.Zero;
        EnumWindows((h, d) => {
            if (!IsWindowVisible(h)) return true;
            var text = new StringBuilder(64);
            GetWindowText(h, text, 64);
            if (text.ToString() == "MacCanvas") { found = h; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    public static bool Owns(IntPtr window, int x, int y) {
        var p = new POINT { X = x, Y = y };
        return GetAncestor(WindowFromPoint(p), 2) == window;
    }
    static void Send(params INPUT[] inputs) {
        if (SendInput((uint)inputs.Length, inputs, Marshal.SizeOf(typeof(INPUT))) != inputs.Length)
            throw new InvalidOperationException("Windows blocked the synthesized input.");
    }
    static INPUT Mouse(uint flags, uint data) { var i = new INPUT { type = 0 }; i.u.mi.flags = flags; i.u.mi.data = data; return i; }
    static INPUT Key(ushort vk, bool up) {
        var i = new INPUT { type = 1 };
        i.u.ki.vk = vk; i.u.ki.scan = (ushort)MapVirtualKey(vk, 0); i.u.ki.flags = up ? 2u : 0u;
        return i;
    }
    public static void Click() { Send(Mouse(0x0002, 0), Mouse(0x0004, 0)); }
    public static void Wheel(int delta) { Send(Mouse(0x0800, unchecked((uint)delta))); }
    public static void Chord(ushort modifier, ushort key) { Send(Key(modifier, false), Key(key, false), Key(key, true), Key(modifier, true)); }
    public static void Press(ushort vk) { Send(Key(vk, false), Key(vk, true)); }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern short VkKeyScan(char ch);
    public static void TypeChar(char ch) {
        short code = VkKeyScan(ch);
        if (code == -1) throw new InvalidOperationException("The keyboard layout has no key for: " + ch);
        ushort vk = (ushort)(code & 0xff);
        if ((code & 0x100) != 0) Send(Key(0x10, false), Key(vk, false), Key(vk, true), Key(0x10, true));
        else Press(vk);
    }
}
'@

$null = [DemoWin]::SetProcessDpiAwarenessContext([IntPtr]-4)
$handle = [DemoWin]::Find()
if ($handle -eq [IntPtr]::Zero) { throw 'MacCanvas is not open.' }
$window = [Windows.Automation.AutomationElement]::FromHandle($handle)
$scale = [DemoWin]::GetDpiForWindow($handle) / 96.0

function Find-Element([string]$Name, $Type) {
    $condition = [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::NameProperty, $Name)
    if ($Type) {
        $condition = [Windows.Automation.AndCondition]::new($condition,
            [Windows.Automation.PropertyCondition]::new([Windows.Automation.AutomationElement]::ControlTypeProperty, $Type))
    }
    foreach ($element in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $condition)) {
        if (-not $element.Current.IsOffscreen) { return $element }
    }
    return $null
}
function Invoke-Element($Element) { $Element.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke() }
function Get-Toggle($Element) { $Element.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern) }
function Test-SidebarOpen {
    $null -ne (Find-Element 'Search saved Macs') -or $null -ne (Find-Element 'Show saved Macs')
}
function Get-Frame {
    $outer = [DemoWin+RECT]::new(); $null = [DemoWin]::GetWindowRect($handle, [ref]$outer)
    $visible = [DemoWin+RECT]::new()
    if ([DemoWin]::DwmGetWindowAttribute($handle, 9, [ref]$visible, 16) -ne 0) { $visible = $outer }
    [pscustomobject]@{ Outer = $outer; Visible = $visible }
}
function Center($Element) {
    $r = $Element.Current.BoundingRectangle
    [pscustomobject]@{ X = [int]($r.Left + $r.Width / 2); Y = [int]($r.Top + $r.Height / 2) }
}
function Set-AppTheme([int]$Light) {
    Set-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize' -Name AppsUseLightTheme -Value $Light -Type DWord
    $result = [IntPtr]::Zero
    $null = [DemoWin]::SendMessageTimeout([IntPtr]0xffff, 0x1A, [IntPtr]::Zero, 'ImmersiveColorSet', 2, 2000, [ref]$result)
}
function Set-TitleBar([int]$Dark) { $value = $Dark; $null = [DemoWin]::DwmSetWindowAttribute($handle, 20, [ref]$value, 4) }

$connected = $null -ne ($mission = Find-Element 'Mission Control' ([Windows.Automation.ControlType]::Button)) -and $mission.Current.IsEnabled
if (-not $DryRun) {
    if (-not $connected) { throw 'Connect MacCanvas to your Mac first: Mission Control is unavailable.' }
    if ($null -eq (Find-Element 'Clipboard sharing: On' ([Windows.Automation.ControlType]::Button))) {
        throw 'Use a High Performance connection with Clipboard: On.'
    }
    if (-not $Preview -and -not (Test-Path -LiteralPath $card)) {
        python (Join-Path $PSScriptRoot 'make_readme_demo_card.py') $card
        if ($LASTEXITCODE -ne 0) { throw 'Could not create the clipboard card image.' }
    }
}

$restore = [ordered]@{}
try {
    if (-not $DryRun) {
        $placement = [DemoWin+WINDOWPLACEMENT]::new()
        $placement.length = [Runtime.InteropServices.Marshal]::SizeOf([type][DemoWin+WINDOWPLACEMENT])
        if (-not [DemoWin]::GetWindowPlacement($handle, [ref]$placement)) { throw 'Cannot read the MacCanvas window placement.' }
        $restore.Placement = $placement
        if ([DemoWin]::IsIconic($handle) -or [DemoWin]::IsZoomed($handle)) {
            $null = [DemoWin]::ShowWindow($handle, 9)
            Start-Sleep -Milliseconds 800
        }

        $themeKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize'
        if (-not $Preview) {
            $restore.AppTheme = (Get-ItemProperty -Path $themeKey -Name AppsUseLightTheme).AppsUseLightTheme
            $wantLight = [int]($Theme -eq 'light')
            if ($restore.AppTheme -ne $wantLight) { Set-AppTheme $wantLight }
            Set-TitleBar ([int]($Theme -eq 'dark'))
        }

        $toggle = Find-Element 'Toggle connections sidebar' ([Windows.Automation.ControlType]::Button)
        $restore.SidebarOpen = Test-SidebarOpen
        if (-not $restore.SidebarOpen) { Invoke-Element $toggle; Start-Sleep -Milliseconds 500 }
        $ctrl = Get-Toggle (Find-Element 'Ctrl shortcuts act as Command' ([Windows.Automation.ControlType]::CheckBox))
        $reverse = Get-Toggle (Find-Element 'Reverse scroll direction' ([Windows.Automation.ControlType]::CheckBox))
        $restore.CtrlOn = $ctrl.Current.ToggleState -eq 'On'
        $restore.ReverseOn = $reverse.Current.ToggleState -eq 'On'
        if (-not $restore.CtrlOn) { $ctrl.Toggle() }
        if ($restore.ReverseOn) { $reverse.Toggle() }
        Invoke-Element $toggle
        Start-Sleep -Milliseconds 500
        $dismiss = Find-Element 'Dismiss' ([Windows.Automation.ControlType]::Button)
        if ($null -ne $dismiss -and $dismiss.Current.IsEnabled) { Invoke-Element $dismiss }

        $frame = Get-Frame
        $work_area = [DemoWin+RECT]::new(); $null = [DemoWin]::SystemParametersInfo(0x30, 0, [ref]$work_area, 0)
        $visibleW = [int][Math]::Round(1240 * $scale); $visibleH = [int][Math]::Round(850 * $scale)
        $left = $frame.Visible.Left - $frame.Outer.Left; $top = $frame.Visible.Top - $frame.Outer.Top
        $extraW = ($frame.Outer.Right - $frame.Outer.Left) - ($frame.Visible.Right - $frame.Visible.Left)
        $extraH = ($frame.Outer.Bottom - $frame.Outer.Top) - ($frame.Visible.Bottom - $frame.Visible.Top)
        $x = $work_area.Left + [int](($work_area.Right - $work_area.Left - $visibleW) / 2)
        $y = $work_area.Top + [int](($work_area.Bottom - $work_area.Top - $visibleH) / 2)
        $null = [DemoWin]::SetWindowPos($handle, [IntPtr]::Zero, $x - $left, $y - $top, $visibleW + $extraW, $visibleH + $extraH, 0x0014)
        Start-Sleep -Milliseconds 1500

        if (-not $Preview) {
            powershell.exe -NoProfile -STA -Command "Add-Type -AssemblyName System.Windows.Forms, System.Drawing; `$i = [Drawing.Image]::FromFile('$card'); [Windows.Forms.Clipboard]::SetImage(`$i); `$i.Dispose()"
            if ($LASTEXITCODE -ne 0) { throw 'Could not put the card on the Windows clipboard.' }
        }
    }

    $frame = Get-Frame
    $vis = $frame.Visible
    $visW = $vis.Right - $vis.Left; $visH = $vis.Bottom - $vis.Top
    $outW = 960
    $outH = [int]([Math]::Round($visH * $outW / [double]$visW / 2) * 2)
    $sx = $outW / [double]$visW; $sy = $outH / [double]$visH
    function To-Gif($X, $Y) { @([Math]::Round(($X - $vis.Left) * $sx, 1), [Math]::Round(($Y - $vis.Top) * $sy, 1)) }

    $canvasElement = Find-Element 'Remote desktop'
    if ($null -eq $canvasElement) { throw 'The Remote desktop area was not found.' }
    $c = $canvasElement.Current.BoundingRectangle
    $macW = 16.0; $macH = 9.0
    $status = $window.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.Name -match 'Mac screen (\d+)\s*[x×]\s*(\d+)' } | Select-Object -First 1
    if ($status -and $status.Current.Name -match 'Mac screen (\d+)\s*[x×]\s*(\d+)') { $macW = [double]$Matches[1]; $macH = [double]$Matches[2] }
    $fit = [Math]::Min($c.Width / $macW, $c.Height / $macH)
    $video = [pscustomobject]@{ W = $macW * $fit; H = $macH * $fit }
    $video | Add-Member X ($c.Left + ($c.Width - $video.W) / 2)
    $video | Add-Member Y ($c.Top + ($c.Height - $video.H) / 2)
    function Mac-Point([double]$U, [double]$V) {
        [pscustomobject]@{ X = [int]($video.X + $U * $video.W); Y = [int]($video.Y + $V * $video.H) }
    }
    $safari = Mac-Point 0.25 0.55
    $notes = Mac-Point 0.80 0.42
    # The Terminal space's thumbnail in Mission Control's expanded Spaces bar.
    $terminal = Mac-Point 0.576 0.101
    $rest = Mac-Point 0.78 0.72
    $mission = Find-Element 'Mission Control' ([Windows.Automation.ControlType]::Button)
    $missionCenter = Center $mission
    $mr = $mission.Current.BoundingRectangle

    $geometry = [ordered]@{
        scale = $scale; window = @($vis.Left, $vis.Top, $visW, $visH); canvas = @($c.Left, $c.Top, $c.Width, $c.Height)
        mac = @($macW, $macH); status = $status.Current.Name
    }
    Write-Output ("Geometry: " + ($geometry | ConvertTo-Json -Compress))

    function Save-Still([string]$Path, $Targets) {
        $outer = $frame.Outer
        $still = [Drawing.Bitmap]::new($outer.Right - $outer.Left, $outer.Bottom - $outer.Top, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
        $g = [Drawing.Graphics]::FromImage($still)
        $dc = $g.GetHdc()
        try { $null = [DemoWin]::PrintWindow($handle, $dc, 2) } finally { $g.ReleaseHdc($dc) }
        $g.SmoothingMode = [Drawing.Drawing2D.SmoothingMode]::AntiAlias
        $pen = [Drawing.Pen]::new([Drawing.Color]::FromArgb(255, 255, 59, 48), 6)
        $font = [Drawing.Font]::new('Segoe UI Semibold', 20)
        $label = [Drawing.SolidBrush]::new([Drawing.Color]::FromArgb(220, 0, 0, 0))
        foreach ($target in $Targets) {
            $x = $target[0].X - $outer.Left; $y = $target[0].Y - $outer.Top
            $g.DrawEllipse($pen, $x - 24, $y - 24, 48, 48)
            $g.DrawLine($pen, $x - 38, $y, $x + 38, $y); $g.DrawLine($pen, $x, $y - 38, $x, $y + 38)
            $size = $g.MeasureString($target[1], $font)
            $lx = [Math]::Min($x + 30, $still.Width - $size.Width - 10)
            $g.FillRectangle($label, $lx, $y + 30, $size.Width + 12, $size.Height + 6)
            $g.DrawString($target[1], $font, [Drawing.Brushes]::White, $lx + 6, $y + 33)
        }
        $g.Dispose()
        $crop = $still.Clone([Drawing.Rectangle]::new($vis.Left - $outer.Left, $vis.Top - $outer.Top, $visW, $visH), $still.PixelFormat)
        $crop.Save($Path, [Drawing.Imaging.ImageFormat]::Png)
        $crop.Dispose(); $still.Dispose()
        Write-Output "Saved $Path"
    }

    if ($Preview) {
        Save-Still (Join-Path $work 'preview.png') @(@($safari, 'Scroll here (browser)'), @($notes, 'Click + Ctrl+V here (Notes)'), @($missionCenter, 'Mission Control'))
        if ($ProbeMissionControl) {
            # Opens and closes Mission Control and hovers the Spaces bar. No typing.
            $null = [DemoWin]::SetCursorPos($notes.X, $notes.Y)
            Start-Sleep -Milliseconds 150
            if (-not [DemoWin]::Owns($handle, $notes.X, $notes.Y)) { throw 'Another window covers MacCanvas.' }
            [DemoWin]::Click()
            Start-Sleep -Milliseconds 400
            Invoke-Element $mission
            Start-Sleep -Milliseconds 1000
            foreach ($step in 1..14) {
                $t = $step / 14.0
                $null = [DemoWin]::SetCursorPos([int]($missionCenter.X + ($terminal.X - $missionCenter.X) * $t), [int]($missionCenter.Y + ($terminal.Y - $missionCenter.Y) * $t))
                Start-Sleep -Milliseconds 50
            }
            Start-Sleep -Milliseconds 900
            Save-Still (Join-Path $work 'preview-mc.png') @(, @($terminal, 'Click here (Terminal space)'))
            Invoke-Element $mission
            Start-Sleep -Milliseconds 1200
            $null = [DemoWin]::SetCursorPos($rest.X, $rest.Y)
            Start-Sleep -Milliseconds 300
            Save-Still (Join-Path $work 'preview-after.png') @()
        }
        return
    }

    $events = [Collections.Generic.List[object]]::new()
    $moves = [Collections.Generic.List[object]]::new()
    $actions = [Collections.Generic.List[object]]::new()
    function Add-Action([double]$T, [scriptblock]$Do) { $actions.Add([pscustomobject]@{ T = $T; Do = $Do; Done = $false }) }
    function Add-Move([double]$T0, [double]$T1, $From, $To) { $moves.Add([pscustomobject]@{ T0 = $T0; T1 = $T1; From = $From; To = $To; Done = $false }) }
    function Assert-Target($Point) {
        if ([DemoWin]::GetForegroundWindow() -ne $handle -or -not [DemoWin]::Owns($handle, $Point.X, $Point.Y)) {
            throw 'MacCanvas lost focus or is covered; stopped before sending input to another app.'
        }
    }

    if ($DryRun) {
        $DurationMs = 2000
        $missionGif = To-Gif $missionCenter.X $missionCenter.Y
        $events.Add(@{ kind = 'click'; t = 400; at = (To-Gif $notes.X $notes.Y) })
        $events.Add(@{ kind = 'keys'; t = 700; keys = @('Ctrl', 'V') })
        $events.Add(@{ kind = 'click'; t = 1300; at = $missionGif; ring = (To-Gif $mr.Left $mr.Top) + @([Math]::Round($mr.Width * $sx, 1), [Math]::Round($mr.Height * $sy, 1)) })
    } else {
        Add-Move 2900 3600 $safari $notes
        Add-Move 5600 6300 $notes $missionCenter
        Add-Move 7200 7900 $missionCenter $terminal
        Add-Move 8700 9300 $terminal $rest
        for ($t = 0; $t -le 2640; $t += 240) { Add-Action $t { Assert-Target $safari; [DemoWin]::Wheel(-120) } }
        Add-Action 3750 { Assert-Target $notes; [DemoWin]::Click() }
        Add-Action 4250 { Assert-Target $notes; [DemoWin]::Chord(0x11, 0x56) }
        Add-Action 6500 { Assert-Target $missionCenter; [DemoWin]::Click() }
        Add-Action 8300 { Assert-Target $terminal; [DemoWin]::Click() }
        $command = 'echo Hello World!'
        for ($k = 0; $k -lt $command.Length; $k++) {
            Add-Action (9500 + 110 * $k) ([scriptblock]::Create("Assert-Target `$rest; [DemoWin]::TypeChar([char]$([int]$command[$k]))"))
        }
        Add-Action 11600 { Assert-Target $rest; [DemoWin]::Press(0x0D) }
        $ring = (To-Gif $mr.Left $mr.Top) + @([Math]::Round($mr.Width * $sx, 1), [Math]::Round($mr.Height * $sy, 1))
        $events.Add(@{ kind = 'click'; t = 3750; at = (To-Gif $notes.X $notes.Y) })
        $events.Add(@{ kind = 'keys'; t = 4250; keys = @('Ctrl', 'V') })
        $events.Add(@{ kind = 'click'; t = 6500; at = (To-Gif $missionCenter.X $missionCenter.Y); ring = $ring })
        $events.Add(@{ kind = 'click'; t = 8300; at = (To-Gif $terminal.X $terminal.Y) })

        # Click into the empty note to bring MacCanvas forward and give the remote canvas
        # keyboard focus (so no focus ring stays on the sidebar button), then start scrolling
        # before the first captured frame so the FPS readout is already live.
        $null = [DemoWin]::SetCursorPos($notes.X, $notes.Y)
        Start-Sleep -Milliseconds 150
        if (-not [DemoWin]::Owns($handle, $notes.X, $notes.Y)) { throw 'Another window covers MacCanvas.' }
        [DemoWin]::Click()
        Start-Sleep -Milliseconds 400
        foreach ($step in 1..10) {
            $t = $step / 10.0
            $null = [DemoWin]::SetCursorPos([int]($notes.X + ($safari.X - $notes.X) * $t), [int]($notes.Y + ($safari.Y - $notes.Y) * $t))
            Start-Sleep -Milliseconds 30
        }
        Start-Sleep -Milliseconds 200
        # Return the page to the top first, so every take starts from the same place.
        foreach ($notch in 1..40) { Assert-Target $safari; [DemoWin]::Wheel(120); Start-Sleep -Milliseconds 25 }
        Start-Sleep -Milliseconds 1500
        foreach ($notch in 1..6) { Assert-Target $safari; [DemoWin]::Wheel(-120); Start-Sleep -Milliseconds 240 }
    }

    $frames = [int][Math]::Floor($DurationMs / $IntervalMs)
    $bytes = $outW * $outH * 4
    $buffer = [byte[]]::new($bytes)
    $outer = $frame.Outer
    $full = [Drawing.Bitmap]::new($outer.Right - $outer.Left, $outer.Bottom - $outer.Top, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $scaled = [Drawing.Bitmap]::new($outW, $outH, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
    $fullGraphics = [Drawing.Graphics]::FromImage($full)
    $scaledGraphics = [Drawing.Graphics]::FromImage($scaled)
    $scaledGraphics.InterpolationMode = [Drawing.Drawing2D.InterpolationMode]::HighQualityBicubic
    $destination = [Drawing.Rectangle]::new(0, 0, $outW, $outH)
    $source = [Drawing.Rectangle]::new($vis.Left - $outer.Left, $vis.Top - $outer.Top, $visW, $visH)
    $times = [Collections.Generic.List[double]]::new()
    $cursor = [Collections.Generic.List[object]]::new()
    $stream = [IO.File]::Create($rawPath)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    try {
        for ($i = 0; $i -lt $frames; $i++) {
            $due = $i * $IntervalMs
            do {
                $now = $clock.Elapsed.TotalMilliseconds
                foreach ($action in $actions) { if (-not $action.Done -and $action.T -le $now) { $action.Done = $true; & $action.Do } }
                foreach ($move in $moves) {
                    if ($move.Done -or $now -lt $move.T0) { continue }
                    $p = [Math]::Min(1.0, ($now - $move.T0) / ($move.T1 - $move.T0))
                    $e = if ($p -lt 0.5) { 4 * $p * $p * $p } else { 1 - [Math]::Pow(-2 * $p + 2, 3) / 2 }
                    $null = [DemoWin]::SetCursorPos([int]($move.From.X + ($move.To.X - $move.From.X) * $e), [int]($move.From.Y + ($move.To.Y - $move.From.Y) * $e))
                    if ($p -ge 1.0) { $move.Done = $true }
                }
                if ($now -lt $due) { Start-Sleep -Milliseconds 4 }
            } while ($now -lt $due)

            $dc = $fullGraphics.GetHdc()
            try { $null = [DemoWin]::PrintWindow($handle, $dc, 2) } finally { $fullGraphics.ReleaseHdc($dc) }
            $scaledGraphics.DrawImage($full, $destination, $source, [Drawing.GraphicsUnit]::Pixel)
            $lock = $scaled.LockBits($destination, [Drawing.Imaging.ImageLockMode]::ReadOnly, [Drawing.Imaging.PixelFormat]::Format32bppArgb)
            try { [Runtime.InteropServices.Marshal]::Copy($lock.Scan0, $buffer, 0, $bytes) } finally { $scaled.UnlockBits($lock) }
            $stream.Write($buffer, 0, $bytes)
            $times.Add([Math]::Round($clock.Elapsed.TotalMilliseconds, 1))
            $point = [DemoWin+POINT]::new(); $null = [DemoWin]::GetCursorPos([ref]$point)
            $cursor.Add((To-Gif $point.X $point.Y))
        }
    } finally {
        $stream.Close()
        $scaledGraphics.Dispose(); $fullGraphics.Dispose(); $scaled.Dispose(); $full.Dispose()
    }
    $fps = [Math]::Round($frames / ($clock.Elapsed.TotalMilliseconds / 1000.0), 2)
    Write-Output "Captured $frames frames at ${outW}x${outH}, ~$fps fps."
    if ($DryRun) {
        $cursor.Clear()
        foreach ($i in 0..($frames - 1)) {
            $t = $i / [Math]::Max(1, $frames - 1)
            $cursor.Add(@([Math]::Round(($notes.X - $vis.Left) * $sx + (($missionCenter.X - $notes.X) * $sx) * $t, 1),
                          [Math]::Round(($notes.Y - $vis.Top) * $sy + (($missionCenter.Y - $notes.Y) * $sy) * $t, 1)))
        }
    }
    $meta = [ordered]@{
        theme = $Theme; width = $outW; height = $outH; frames = $frames; capture_fps = $fps
        times = $times; cursor = $cursor; events = $events
        video = (To-Gif $video.X $video.Y) + @([Math]::Round($video.W * $sx, 1), [Math]::Round($video.H * $sy, 1))
    }
    [IO.File]::WriteAllText($metaPath, ($meta | ConvertTo-Json -Depth 6 -Compress))
} finally {
    if (-not $DryRun) {
        try {
            if ($restore.Contains('SidebarOpen')) {
                $toggle = Find-Element 'Toggle connections sidebar' ([Windows.Automation.ControlType]::Button)
                if (-not (Test-SidebarOpen)) { Invoke-Element $toggle; Start-Sleep -Milliseconds 500 }
                $ctrl = Get-Toggle (Find-Element 'Ctrl shortcuts act as Command' ([Windows.Automation.ControlType]::CheckBox))
                $reverse = Get-Toggle (Find-Element 'Reverse scroll direction' ([Windows.Automation.ControlType]::CheckBox))
                if (($ctrl.Current.ToggleState -eq 'On') -ne $restore.CtrlOn) { $ctrl.Toggle() }
                if (($reverse.Current.ToggleState -eq 'On') -ne $restore.ReverseOn) { $reverse.Toggle() }
                if (-not $restore.SidebarOpen) { Invoke-Element $toggle }
            }
            if ($restore.Contains('Placement')) {
                $saved = $restore.Placement
                $null = [DemoWin]::SetWindowPlacement($handle, [ref]$saved)
            }
        } finally {
            if ($restore.Contains('AppTheme')) {
                $current = (Get-ItemProperty -Path 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize' -Name AppsUseLightTheme).AppsUseLightTheme
                if ($current -ne $restore.AppTheme) { Set-AppTheme $restore.AppTheme }
                Set-TitleBar ([int]($restore.AppTheme -eq 0))
            }
        }
    }
}

python (Join-Path $PSScriptRoot 'render_readme_demo.py') $work $name
if ($LASTEXITCODE -ne 0) { throw 'Rendering the GIF failed.' }
