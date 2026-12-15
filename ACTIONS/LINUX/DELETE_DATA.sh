#!/usr/bin/env bash
set -e
exec python3 "$(dirname "$0")/../PYTHON/DELETE_DATA.py" "$@"
