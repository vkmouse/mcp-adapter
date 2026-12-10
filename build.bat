@echo off
chcp 65001 >nul
setlocal

echo [1/1] Building mcp-adapter...

echo FROM rust:latest> Dockerfile
echo.>> Dockerfile
echo RUN apt-get update ^&^& apt-get install -y --no-install-recommends mingw-w64 ^&^& rm -rf /var/lib/apt/lists/*>> Dockerfile
echo.>> Dockerfile
echo RUN rustup target add x86_64-pc-windows-gnu>> Dockerfile
echo.>> Dockerfile
echo ENV CC_x86_64_pc_windows_gnu=x86_64-w64-mingw32-gcc AR_x86_64_pc_windows_gnu=x86_64-w64-mingw32-ar CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc>> Dockerfile
echo.>> Dockerfile
echo WORKDIR /app>> Dockerfile
echo.>> Dockerfile
echo CMD ["cargo", "build", "--release", "--target", "x86_64-pc-windows-gnu"]>> Dockerfile

wslc build -t rust-win-cross .
if errorlevel 1 goto :error

del Dockerfile

if not exist target\cargo-registry mkdir target\cargo-registry
if not exist target\cargo-git mkdir target\cargo-git

wslc run --rm ^
    -v "%cd%:/workspace" ^
    -v "%cd%\target\cargo-registry:/usr/local/cargo/registry" ^
    -v "%cd%\target\cargo-git:/usr/local/cargo/git" ^
    -w /workspace ^
    rust-win-cross
if errorlevel 1 goto :error

echo.
echo Build finished. exe: target\x86_64-pc-windows-gnu\release\mcp-adapter.exe
goto :end

:error
echo.
echo Build failed.

:end
pause
