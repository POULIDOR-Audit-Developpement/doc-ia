#!/bin/bash
# Entrypoint ollama doc-ia : le modèle est déjà BAKÉ dans l'image —
# AUCUN téléchargement au boot, AUCUN `ollama pull`.
# - Cas nominal : le volume /root/.ollama a été pré-rempli depuis l'image au
#   premier montage → `docia-llm` est déjà listé, on sert directement.
# - Cas volume préexistant vide/stale : recréation DEPUIS LE GGUF BAKÉ
#   (/models, opération 100 % locale — hors ligne, jamais de registre).
set -euo pipefail

# Serveur ollama en arrière-plan (requis par `ollama list`/`ollama create`)
ollama serve &
SERVE_PID=$!

# Boucle de polling (même pattern que le build Dockerfile.ollama :
# 60 × 1 s) — un `sleep` fixe peut rater un démarrage lent du serveur.
i=0
until ollama list >/dev/null 2>&1; do
    i=$((i+1))
    [ "$i" -gt 60 ] && { echo "[doc-ia ollama] serve injoignable au boot" >&2; exit 1; }
    sleep 1
done

if ! ollama list | grep -q docia-llm; then
    echo "[doc-ia ollama] modèle absent du volume — recréation locale depuis /models/Modelfile (offline)…"
    ollama create docia-llm -f /models/Modelfile
fi
echo "[doc-ia ollama] prêt — modèle docia-llm disponible"

wait "$SERVE_PID"
