@echo off
python "%~dp0..\PYTHON\DELETE_DATA.py" %*
exit /b %errorlevel%
