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
#    équivalent : Pillow écrit le PNG en PDF.
python3 -c "from PIL import Image; Image.open('p-1.png').save('scan_fallback.pdf')"

# 5. tiny.pdf (Task 7) : PDF 1 page, 5 caractères (« HELLO ») — en-deçà du
#    scan threshold (< 20) ET de DOCIA_MIN_TEXT_CHARS (200) : garde
#    « texte_insuffisant » sans appel LLM. Source : tiny.ps.
ps2pdf -sPAPERSIZE=a4 tiny.ps tiny.pdf
```

Propriétés attendues :
- `sample_native.pdf` : `pdftotext -enc UTF-8 … -` contient « CONTRAT »
  (≥ 20 chars → pas de fallback OCR) ;
- `scan_fallback.pdf` : `pdftotext` renvoie < 20 chars (couche texte absente)
  → l'implémentation doit déclencher l'OCR et retrouver un mot de la page ;
- `photo.png` : OCR tesseract direct (`-l fra`) → texte non vide ;
- `tiny.pdf` : `pdftotext` renvoie exactement 5 caractères (« HELLO ») —
  l'extraction passe par l'OCR (tesseract requis pour ce test, cf. garde
  skip de test_processor.rs), le résultat reste sous le seuil de lisibilité.
