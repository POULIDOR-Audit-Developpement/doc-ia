@echo off
python "%~dp0..\PYTHON\STATUS.py" %*
exit /b %errorlevel%
