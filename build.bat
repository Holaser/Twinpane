@echo off
rem Derler, testleri calistirir ve dist\Twinpane.exe'yi uretir.
rem Gerekli: Rust (https://rustup.rs) ve Visual Studio 2022 "C++ ile masaustu gelistirme".
setlocal
cd /d "%~dp0" || exit /b 1
rem Uzun klasor yollari derleyiciyi bozmasin.
set "CARGO_TARGET_DIR=C:\Twinpane-build"
rem .cargo\config.toml'daki guvenlik ayarlarini ezmesin.
set "RUSTFLAGS="
rem Kullanici adini iceren klasor yollari exe'ye yazilmasin.
set "REMAP=target.x86_64-pc-windows-msvc.rustflags=['--remap-path-prefix=%USERPROFILE%=~']"
where cargo >nul 2>&1 || (echo Rust bulunamadi: https://rustup.rs & exit /b 1)
cargo test --release --locked --config "%REMAP%" || (echo TESTLER BASARISIZ & exit /b 1)
cargo build --release --locked --config "%REMAP%" || exit /b 1
if not exist dist mkdir dist
copy /y "%CARGO_TARGET_DIR%\release\Twinpane.exe" "dist\Twinpane.exe" >nul || exit /b 1
echo Tamam: %~dp0dist\Twinpane.exe
