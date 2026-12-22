# Runs cargo with the ARM64 LLVM tools.
#   .\build.ps1 test              runs the tests
#   .\build.ps1 build --release   builds the program
#   .\build.ps1 package           builds it and writes the download to dist
$llvm = Get-ChildItem "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\MartinStorsjo.LLVM-MinGW*\*\bin" -Directory | Select-Object -Last 1
if (-not $llvm) { throw 'Missing C tools. Run: winget install MartinStorsjo.LLVM-MinGW.UCRT' }
$env:PATH = "$($llvm.FullName);$env:USERPROFILE\.cargo\bin;$env:PATH"
$env:CC_aarch64_pc_windows_gnullvm = 'aarch64-w64-mingw32-clang'
# Build output stays out of the project folder, which may be synced.
if (-not $env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$env:USERPROFILE\.cargo\target-quiet-copy" }
$package = $args[0] -eq 'package'
Push-Location $PSScriptRoot
try {
    if ($package) {
        # No personal folder names inside the program.
        $env:CARGO_ENCODED_RUSTFLAGS = @('-C', 'target-feature=+crt-static', "--remap-path-prefix=$env:USERPROFILE\.cargo=cargo", "--remap-path-prefix=$PSScriptRoot=quiet-copy") -join [char]0x1f
        cargo build --release --locked
    } else { cargo @args }
    if ($LASTEXITCODE -or -not $package) { exit $LASTEXITCODE }
    $version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "(.+?)"').Groups[1].Value
    $name = "Quiet-Copy-$version-Windows11-ARM64-Portable"
    New-Item -ItemType Directory -Force dist | Out-Null
    $folder = Join-Path $env:CARGO_TARGET_DIR $name
    New-Item -ItemType Directory -Force $folder | Out-Null
    Copy-Item "$env:CARGO_TARGET_DIR\release\quiet-copy.exe" "$folder\QuietCopy.exe"
    Copy-Item About.txt, LICENSE, NOTICE, ThirdPartyNotices.txt $folder
    Compress-Archive "$folder\*" "dist\$name.zip" -Force
    "$((Get-FileHash "dist\$name.zip" -Algorithm SHA256).Hash.ToLower())  $name.zip" | Set-Content "dist\Quiet-Copy-$version-SHA256.txt" -Encoding ascii
    Get-Item "dist\$name.zip" | Select-Object Name, Length
} finally { Pop-Location }
