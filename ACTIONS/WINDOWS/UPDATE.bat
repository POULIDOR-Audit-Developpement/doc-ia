@echo off
python "%~dp0..\PYTHON\UPDATE.py" %*
exit /b %errorlevel%
