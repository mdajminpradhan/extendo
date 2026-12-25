# Builds and signs the display driver. Needs Visual Studio with the WDK (windows-2022 runner).
param([string]$Arch = "x64", [string]$Out = "out")
$ErrorActionPreference = "Stop"
$here = $PSScriptRoot
$vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -property installationPath
$msbuild = Join-Path $vs "MSBuild\Current\Bin\MSBuild.exe"
& $msbuild "$here\SudoVDA.vcxproj" /m /nologo /v:minimal /p:Configuration=Release /p:Platform=$Arch /p:SignMode=Off /p:SpectreMitigation=false /p:Driver_SpectreMitigation=false /p:OutDir="$here\build\$Arch\" /p:IntDir="$here\obj\$Arch\"
if ($LASTEXITCODE) { throw "driver build failed" }

New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
$dll = Get-ChildItem "$here\build\$Arch" -Recurse -Filter SudoVDA.dll | Select-Object -First 1
$inf = Get-ChildItem "$here\build\$Arch" -Recurse -Filter SudoVDA.inf | Select-Object -First 1
Copy-Item $dll.FullName, $inf.FullName $Out
Get-Content "$Out\SudoVDA.inf"

$kit = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
$inf2cat = (Get-ChildItem $kit -Recurse -Filter inf2cat.exe | Sort-Object FullName | Select-Object -Last 1).FullName
$signtool = (Get-ChildItem $kit -Recurse -Filter signtool.exe | Where-Object FullName -match '\\x64\\' | Sort-Object FullName | Select-Object -Last 1).FullName
$os = if ($Arch -eq "ARM64") { "10_VB_ARM64,10_CO_ARM64" } else { "10_VB_X64,10_CO_X64" }
Remove-Item "$Out\*.cat" -ErrorAction SilentlyContinue
& $inf2cat /driver:$Out /os:$os /uselocaltime
if ($LASTEXITCODE) { throw "inf2cat failed" }

# One-off certificate: end-entity only (cannot issue others), code signing only, key destroyed below.
$cert = New-SelfSignedCertificate -Type CodeSigningCert -Subject "CN=Extendo Display Driver" -CertStoreLocation Cert:\CurrentUser\My `
  -KeyExportPolicy NonExportable -HashAlgorithm SHA256 -NotAfter (Get-Date).AddYears(15)
try {
  # The catalog holds the hashes of the INF and DLL, so it is the only file that needs a signature.
  & $signtool sign /sha1 $cert.Thumbprint /fd sha256 /tr http://timestamp.digicert.com /td sha256 "$Out\sudovda.cat"
  if ($LASTEXITCODE) { throw "signing failed" }
  Export-Certificate -Cert $cert -FilePath "$Out\extendo-driver.cer" | Out-Null
} finally {
  Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey -Force
}
Get-ChildItem $Out
