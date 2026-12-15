@echo off
setlocal
"%~dp0cc-pet-rs\target\release\cc-pet.exe" --agy %*
exit /b %errorlevel%
