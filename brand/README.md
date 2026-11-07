# Nexi Click brand kit

The logo is the **night owl remote**: a TV remote that is also a night owl. Its two round buttons are the eyes, looking
up at the screen, and the number pad is its chest. The owl sets the living-room-at-night mood, and the remote says what
the product does.

Open `guidelines.html` (or `guidelines.png`) for the one-page usage guide, and `presentation/board.html` (or
`presentation/slides/`) for the presentation with mockups.

## What's here

| Folder | Contents |
|---|---|
| `logo/svg/` | Masters. `symbol`, `horizontal`, `stacked`, `wordmark`, each in `black` (for light backgrounds) and `white` (for dark ones). `symbol-small` and `symbol-tiny` are the small-size cuts. |
| `logo/png/` | The same files as transparent PNGs (symbols 1024 px, lockups 2400 px wide). |
| `app-icons/web/` | Drop-in replacements for `web/icons/` (same file names), plus `favicon.svg` and `favicon.ico`. |
| `app-icons/windows/icon.ico` | Replacement for `assets/icon.ico`, used for the exe and the tray (16–256 px). |
| `app-icons/preview.png` | Every icon at its real pixel size, on light and dark. |
| `presentation/` | The board, its spec and the slide PNGs. |
| `source/` | `build_owl.py` regenerates every file above from code. |
| `banner.png` | The README banner, rendered from `source/banner.html` (the command is in the file). |

## Which file where

- **App icon, PWA, favicon**: the files in `app-icons/`. They already switch drawings by size: plain eyes at 16–20 px,
  ring eyes at 24–48 px, full detail from 64 px.
- **Light background** (documents, print, the README on GitHub light): `nexi-click-horizontal-black.svg`.
- **Dark background** (the app, the PC page): `nexi-click-horizontal-white.svg`. The white files use the reversed cut of
  the owl, with slightly bigger holes, so the eyes don't fill in.

## Colours

Black and white, nothing else. The logo is always one colour: black on light backgrounds, white on dark ones (21:1
either way).

| Name | HEX | RGB | CMYK | Use |
|---|---|---|---|---|
| Black | `#000000` | 0 0 0 | 0 0 0 100 | The logo on light, the app icon tile |
| White | `#FFFFFF` | 255 255 255 | 0 0 0 0 | The logo on dark |

The app's dark interface uses neutral greys between these (`web/controller.css`), with white marking what is active.

## Type

Barlow Semi Condensed Bold for the wordmark and headings, and Barlow 400/600 for interface text. Both are under the SIL
Open Font License (`web/fonts/OFL.txt`). The wordmark in the logo files is converted to outlines.

## Rebuild

```sh
pip install fonttools skia-pathops pillow
python3 brand/source/build_owl.py
```

PNG rendering needs a `render_png.py` module with `render(src, dst, width, height) -> bool` (headless Chrome works).
Put it next to `build_owl.py`, or set `LOGO_SCRIPTS` to its folder.

## Craft notes

- Built on a 256 grid: the body is 112 wide, the eyes are Ø42 on one line, and the beak is a 60° point. Each pupil is
  offset (+4, −3) so the owl looks up at the screen.
- The light-on-dark files use a slightly opened drawing (holes +1, pupils −0.5) to counter irradiation, so the owl
  doesn't look heavier on dark.
- App tiles nudge the owl up 2 %, because the thin tuft tips make a bbox-centred mark look low.
- Checks: an SVG audit of all 18 masters (symbols 99, lockups 98, wordmark 97). None of them has a warning; the
  deductions are notes only: outlined type has many points, viewBoxes are fractional, the owl is taller than wide, and
  the wordmark alone is extra wide. I also ran pixel tests at 16/20/24/32/48/64 px for each cut, on light and dark
  backgrounds, and previewed the icons at their real size.

## Still open

- **Trademark**: no clearance search has been done. Run one (trademark databases and a reverse image search) before
  relying on the mark.
- Installed in the app on 2026-11-06: `web/icons/` (plus `owl.svg`, the bare owl used in the page headers) and
  `assets/icon.ico`. The previous icons are in `old-app-icons/`; delete that folder once you're happy. After changing
  icons again, copy them the same way, bump `CACHE_VERSION` in `web/sw.js` and rebuild.
- The business-card and website mockups use placeholder names and domains.
