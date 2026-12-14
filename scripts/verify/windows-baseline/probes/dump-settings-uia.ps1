[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -AssemblyName UIAutomationClient
Add-Type -AssemblyName UIAutomationTypes

$root = [System.Windows.Automation.AutomationElement]::RootElement
$all = $root.FindAll([System.Windows.Automation.TreeScope]::Children, [System.Windows.Automation.Condition]::TrueCondition)
$target = $null
for ($i = 0; $i -lt $all.Count; $i++) {
    $e = $all.Item($i)
    if ($e.Current.Name -like "*设置*") { $target = $e; break }
}
if (-not $target) { Write-Output "NO SETTINGS WINDOW"; exit 1 }
Write-Output ("WINDOW: " + $target.Current.Name + " class=" + $target.Current.ClassName + " handle=" + $target.Current.NativeWindowHandle)

$desc = $target.FindAll([System.Windows.Automation.TreeScope]::Descendants, [System.Windows.Automation.Condition]::TrueCondition)
Write-Output ("COUNT: " + $desc.Count)
for ($i = 0; $i -lt $desc.Count; $i++) {
    $el = $desc.Item($i)
    try {
        $name = $el.Current.Name
        $type = $el.Current.ControlType.ProgrammaticName
        $auto = $el.Current.AutomationId
        $rect = $el.Current.BoundingRectangle
        if ($name -or $auto) {
            Write-Output ("{0}`t{1}`tname='{2}'`tauto='{3}'`t{4},{5},{6},{7}" -f $i,$type,$name,$auto,[int]$rect.X,[int]$rect.Y,[int]$rect.Width,[int]$rect.Height)
        }
    } catch { }
}
