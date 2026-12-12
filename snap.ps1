$ErrorActionPreference = "Continue"
$gp = Get-Process mcl-desktop-gpui -ErrorAction SilentlyContinue | Select-Object -First 1
if ($gp) { echo ("alive pid=" + $gp.Id) } else { echo "DEAD" }
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap(786, 1135)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen((New-Object System.Drawing.Point(40, 40)), [System.Drawing.Point]::Empty, (New-Object System.Drawing.Size(786, 1135)))
$bmp.Save("C:\mcl-target\panel-now.png", [System.Drawing.Imaging.ImageFormat]::Png)
$g.Dispose(); $bmp.Dispose()
echo "saved"