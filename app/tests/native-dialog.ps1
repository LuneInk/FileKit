# Fill the "File name" field on our own test process only. UI Automation avoids
# typing into the focused application or using the user's clipboard.
param([Parameter(Mandatory)][int]$AppPid,[Parameter(Mandatory)][string]$Selection)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$target = Get-Process -Id $AppPid
if ($target.ProcessName -ne 'file-toolbox-tauri') {throw 'Unexpected process'}
$absolute = (Get-Item -LiteralPath $Selection).FullName
$testRoot = Join-Path ([IO.Path]::GetTempPath()) 'FileKit-WebView2-'
if (!$absolute.StartsWith($testRoot,[StringComparison]::OrdinalIgnoreCase)) { throw 'Not a disposable test selection' }
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class PickerControl {
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr parent, int id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string label);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr hwnd, uint message, IntPtr param, string text);
    [DllImport("user32.dll")] static extern bool PostMessage(IntPtr hwnd, uint message, IntPtr param, IntPtr detail);
    public static bool Fill(IntPtr dlg, string path) {
        if (dlg==IntPtr.Zero) return false;
        var container = GetDlgItem(dlg,1148);
        var edit = GetDlgItem(dlg,1152);
        if (container!=IntPtr.Zero) {
            var combo=FindWindowEx(container, IntPtr.Zero, "ComboBox", null);
            edit=FindWindowEx(combo==IntPtr.Zero ? container : combo,IntPtr.Zero,"Edit",null);
            if(edit==IntPtr.Zero) edit=FindWindowEx(container, IntPtr.Zero, "Edit", null);
        }
        var button=GetDlgItem(dlg,1);
        if (edit==IntPtr.Zero || button==IntPtr.Zero) return false;
        if (SendMessage(edit, 0x000c, IntPtr.Zero, path)==IntPtr.Zero) return false;
        return PostMessage(button,0x00F5,IntPtr.Zero,IntPtr.Zero);
    }
}
'@
$root = [System.Windows.Automation.AutomationElement]::RootElement
$scope = [System.Windows.Automation.TreeScope]
$element = [System.Windows.Automation.AutomationElement]
$find = [System.Windows.Automation.PropertyCondition]::new($element::ProcessIdProperty,$AppPid)
$deadline = [DateTime]::UtcNow.AddSeconds(5)
do {
    $dialog = $root.FindAll($scope::Children,$find) | Where-Object { $_.Current.ClassName -eq '#32770' } | Select-Object -First 1
    if ($null -ne $dialog) {
        if ([PickerControl]::Fill([IntPtr]$dialog.Current.NativeWindowHandle,$absolute)) { exit 0 }
        $edits = $dialog.FindAll($scope::Descendants,[System.Windows.Automation.PropertyCondition]::new(
            $element::ControlTypeProperty,[System.Windows.Automation.ControlType]::Edit))
        $inputField = $edits | Where-Object { $_.Current.AutomationId -in @('1001','1152','FileNameControlHost') } | Select-Object -First 1
        if (!$inputField) {
            $inputField = $dialog.FindFirst($scope::Descendants,[System.Windows.Automation.PropertyCondition]::new($element::AutomationIdProperty,'1148'))
        }
        $ok = $dialog.FindFirst($scope::Descendants,[System.Windows.Automation.PropertyCondition]::new($element::AutomationIdProperty,'1'))
        if ($null -ne $inputField -and $null -ne $ok -and
                $inputField.GetCurrentPropertyValue($element::IsValuePatternAvailableProperty) -and
                $ok.GetCurrentPropertyValue($element::IsInvokePatternAvailableProperty)) {
            $value = $inputField.GetCurrentPattern([System.Windows.Automation.ValuePattern]::Pattern)
            $value.SetValue($absolute)
            if ($value.Current.Value -ne $absolute) {throw 'File dialog selection mismatch'}
            $ok.GetCurrentPattern([System.Windows.Automation.InvokePattern]::Pattern).Invoke()
            exit 0
        }
    }
    Start-Sleep -Milliseconds 120
} while ([DateTime]::UtcNow -lt $deadline)
if ($dialog) {
    $dialog.FindAll($scope::Descendants,[System.Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $_.Current.ControlType.ProgrammaticName -match 'Button|ComboBox|Edit' -and $_.Current.AutomationId -notlike 'System.*' } |
        ForEach-Object { Write-Host $_.Current.ClassName $_.Current.AutomationId $_.Current.Name }
    $dialog.GetCurrentPattern([System.Windows.Automation.WindowPattern]::Pattern).Close()
}
throw 'FileKit file selection timed out'
