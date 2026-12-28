[CmdletBinding()]
param([switch]$Test)
$ErrorActionPreference='Stop'
# 迭代前强制关闭正在运行的旧进程，避免覆盖 exe 失败。
foreach($name in @('阿斗远程.exe','DeskLab.exe','DeskLab-native.exe','DeskLab-native-v1.exe')){
    & taskkill /F /IM $name 2>$null | Out-Null
}
$vswhere=Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
$vs=& $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if(!$vs){throw 'Visual Studio C++ x64 tools are required'}
$cmake=Join-Path $vs 'Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin'
if(Test-Path $cmake){
    $env:CMAKE=Join-Path $cmake 'cmake.exe'
    $env:PATH="$cmake;$env:PATH"
}
Push-Location -LiteralPath (Join-Path $PSScriptRoot 'rust')
try{
    if($Test){& cargo test; if($LASTEXITCODE){throw 'Rust tests failed'}}
    & cargo build --release
    if($LASTEXITCODE){throw 'Rust build failed'}
    $dest=Join-Path $PSScriptRoot '阿斗远程.exe'
    Copy-Item -LiteralPath 'target\release\DeskLab.exe' -Destination $dest -Force
    Write-Output "Built $dest"
}finally{Pop-Location}
