@echo off
python "%~dp0..\PYTHON\STOP.py" %*
exit /b %errorlevel%
