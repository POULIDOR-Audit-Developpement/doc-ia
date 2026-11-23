# Fixtures de tests (Task 4, plan 2026-11-23-doc-ia-v0.1)

Fixtures binaires committées une fois (ruling : « seule la propriété compte »).
Régénération depuis un PostScript source (outils : `ps2pdf`/poppler/Pillow —
tous présents dans l'image de build ; `img2pdf` absent sur l'hôte →
équivalent Pillow, commandes réelles) :

```sh
# 1. PDF natif : 2 pages de texte (« CONTRAT DE TRAVAIL »)
ps2pdf -sPAPERSIZE=a4 contrat.ps sample_native.pdf   # source: contrat.ps, voir rapport de lot

# 2. Rasterisation page 1 (PNG)
pdftoppm -png -r 100 sample_native.pdf p

# 3. photo.png = rendu PNG de la page 1 (texte rendu, pour OCR direct)
cp p-1.png photo.png

# 4. scan_fallback.pdf = PDF IMAGE SEUL (sans couche texte) — img2pdf absent,
#    équivalent : Pillow écrit le PNG en PDF image.
python3 -c "from PIL import Image; Image.open('p-1.png').save('scan_fallback.pdf')"
```

Propriétés attendues :
- `sample_native.pdf` : `pdftotext -enc UTF-8 … -` contient « CONTRAT »
  (≥ 20 chars → pas de fallback OCR) ;
- `scan_fallback.pdf` : `pdftotext` renvoie < 20 chars (couche texte absente)
  → l'implémentation doit déclencher l'OCR et retrouver un mot de la page ;
- `photo.png` : OCR tesseract direct (`-l fra`) → texte non vide.
