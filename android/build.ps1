param([switch]$NativeOnly,[switch]$SkipNative,[switch]$Lab,[string]$Abi="both")
$ErrorActionPreference="Stop"
Set-Location $PSScriptRoot
$env:ANDROID_HOME=if($env:ANDROID_HOME){$env:ANDROID_HOME}else{"$env:LOCALAPPDATA\Android\Sdk"}
if(!(Test-Path "$env:JAVA_HOME\bin\javac.exe")){$env:JAVA_HOME=(Get-ChildItem D:\dev\jdk21 -Directory)[0].FullName}
$s=$env:ANDROID_HOME
$bt="$s\build-tools\35.0.0"
$ndk="$s\ndk\27.1.12297006\toolchains\llvm\prebuilt\windows-x86_64\bin"
$env:PATH="$env:JAVA_HOME\bin;$ndk;$env:PATH"
$jar="$s\platforms\android-35\android.jar"
$out="$PSScriptRoot\out"
function Invoke-Checked { $exe,$rest=$args; & $exe @rest; if($LASTEXITCODE){throw "$exe ($LASTEXITCODE)"} }
$targets=@{"arm64-v8a"="aarch64-linux-android";"x86_64"="x86_64-linux-android"}
foreach($arch in $targets.Keys){
 if($Abi -ne "both" -and $Abi -ne $arch){continue}
 $triple=$targets[$arch]
 $dir="$out\lib\$arch"
 New-Item -ItemType Directory -Force $dir | Out-Null
 if(!$SkipNative){
  $cc="$ndk\$($triple)28-clang.cmd"
  $env:TARGET_CC=$cc
  $env:TARGET_AR="$ndk\llvm-ar.exe"
  Invoke-Checked cargo build --release --target $triple --locked
  Invoke-Checked $cc -O3 -fvisibility=hidden -shared "-Wl,--exclude-libs,ALL" "-Wl,-z,max-page-size=16384" "-Wl,--no-undefined" "-Wl,--gc-sections" "-Wl,-s" native/bridge.c "target\$triple\release\libadou_android.a" -llog -landroid -ldl -lm -o "$dir\libadou.so"
 }
}
if($NativeOnly){return}
$zxing=Get-ChildItem "D:\dev\gradle-home\caches\modules-2\files-2.1\com.google.zxing\core\3.5.4" -Filter *.jar -Recurse -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName
if(!$zxing){$zxing="$out\core.jar"; if(!(Test-Path $zxing)){Invoke-WebRequest 'https://repo.maven.apache.org/maven2/com/google/zxing/core/3.5.4/core-3.5.4.jar' -OutFile $zxing -UseBasicParsing}}
if((Get-FileHash $zxing -Algorithm SHA1).Hash -ne '955fcd6bcd0723ddfb8ee6ed502d5fdf0e9676a9'){throw 'ZXing checksum'}
$stage="$out\stage-$([guid]::NewGuid().ToString('N').Substring(0,8))"
New-Item -ItemType Directory "$stage\classes","$stage\src" -Force | Out-Null
Invoke-Checked "$bt\aapt2.exe" compile --dir res -o "$stage\res.zip"
$flags=@()
if($Lab){$flags=@('--rename-manifest-package','cn.adou.lab')}
Invoke-Checked "$bt\aapt2.exe" link -I $jar --manifest AndroidManifest.xml --java "$stage\src" -o "$stage\base.apk" @flags "$stage\res.zip"
$files=@(Get-ChildItem java,"$stage\src" -Recurse -Filter *.java | ForEach-Object FullName)
Invoke-Checked javac "-J-Duser.language=en" -encoding UTF-8 -source 11 -target 11 "-Xlint:-options" -classpath "$jar;$zxing" -d "$stage\classes" @files
Invoke-Checked jar cf "$stage\app.jar" -C "$stage\classes" .
Invoke-Checked "$bt\d8.bat" --release --min-api 28 --lib $jar --output $stage "$stage\app.jar" $zxing
Copy-Item "$out\lib" "$stage\lib" -Recurse
Push-Location $stage
try {Invoke-Checked jar uf base.apk classes.dex lib} finally {Pop-Location}
Invoke-Checked "$bt\zipalign.exe" -P 16 4 "$stage\base.apk" "$stage\aligned.apk"
$keyDir="$env:LOCALAPPDATA\AdouAndroidBuild"
New-Item -ItemType Directory -Force $keyDir | Out-Null
$ks="$keyDir\local.p12"
$secret="$keyDir\local.dpapi"
if(!(Test-Path $ks)){
 $env:ADOU_SIGN=[guid]::NewGuid().ToString("N")+[guid]::NewGuid().ToString("N")
 ConvertTo-SecureString $env:ADOU_SIGN -AsPlainText -Force | ConvertFrom-SecureString | Set-Content $secret
 Invoke-Checked keytool -genkeypair -keystore $ks "-storepass:env" ADOU_SIGN "-keypass:env" ADOU_SIGN -alias adou -keyalg RSA -keysize 3072 -validity 10000 -dname "CN=Adou Android Local"
}else{$env:ADOU_SIGN=[Net.NetworkCredential]::new('',(Get-Content $secret | ConvertTo-SecureString)).Password}
$apk=if($Lab){"$out\lab.apk"}else{"$out\Adou-Android.apk"}
try{Invoke-Checked "$bt\apksigner.bat" sign --ks $ks --ks-pass env:ADOU_SIGN --out $apk "$stage\aligned.apk"}finally{$env:ADOU_SIGN=$null}
Invoke-Checked "$bt\apksigner.bat" verify --verbose $apk
Invoke-Checked "$bt\zipalign.exe" -c -P 16 4 $apk
Write-Host $apk