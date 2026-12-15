@echo off
python "%~dp0..\PYTHON\LOGS.py" %*
exit /b %errorlevel%
