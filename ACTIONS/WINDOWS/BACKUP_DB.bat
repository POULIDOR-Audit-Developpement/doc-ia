@echo off
python "%~dp0..\PYTHON\BACKUP_DB.py" %*
exit /b %errorlevel%
