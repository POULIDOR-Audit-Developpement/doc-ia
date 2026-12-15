@echo off
python "%~dp0..\PYTHON\COMMIT.py" %*
exit /b %errorlevel%
