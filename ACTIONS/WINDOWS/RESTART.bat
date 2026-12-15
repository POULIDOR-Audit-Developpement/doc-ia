@echo off
python "%~dp0..\PYTHON\RESTART.py" %*
exit /b %errorlevel%
