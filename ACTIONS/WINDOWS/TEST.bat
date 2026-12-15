@echo off
python "%~dp0..\PYTHON\TEST.py" %*
exit /b %errorlevel%
