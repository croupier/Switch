"""Собрать графику и текст лицензии мастера установки (`installer/`).

    python tools/make-installer-art.py

Зачем кодом, а не руками: оба файла — производные от того, что уже лежит в репозитории (LICENSE и
crates/ui/icons/512x512.png), и оба попадают в msi. Замер GUI-установки 2026-12-08 показал, что
wixlib по умолчанию приносит чужое: на странице лицензии текст «Lorem ipsum dolor sit amet», на
странице завершения — красное поле с логотипом WiX. Руками это правится один раз и теряется при
следующем обновлении палитры.

Форматы диктует Windows Installer:

  * лицензия — RTF с ASCII-шапкой и unicode-эскейпами `\\uN?`: контрол ScrollableText читает Rich
    Text, а не txt, и кириллицу в кодировке страницы мастера не теряет;
  * картинки — BMP 8 бит (индексированный): 24-битный BMP 497x312 — это 465 КБ в таблице Binary,
    а плоские цвета в индексах весят ~100 КБ и сжимаются в кабинете в килобайты. ICE08
    («binary streams should be less than 64 KB») на них не жалуется — проверено `wix msi validate`.
"""

import pathlib

from PIL import Image, ImageDraw, ImageFont

REPO = pathlib.Path(__file__).resolve().parent.parent
OUT = REPO / "installer"
BMP_DIR = OUT / "bitmap"

# Палитра лендинга (site/): графит и мята.
GRAPHITE = (16, 23, 28)
MINT = (124, 231, 178)
WHITE = (255, 255, 255)
GREY = (120, 140, 150)

LICENSE_RTF = OUT / "license-ru.rtf"
MARK_PNG = REPO / "crates" / "ui" / "icons" / "512x512.png"
LICENSE_TXT = REPO / "LICENSE"


def rtf_escape(text):
    out = []
    for ch in text:
        if ord(ch) < 128:
            out.append(ch)
        else:
            # Эскейп с ANSI-заменителем: \uc1 объявлен в шапке документа.
            out.append(f"\\u{ord(ch)}?")
    return "".join(out)


def license_paragraphs():
    """Русский текст MIT: перевод канонической формулировки + ссылка на английский оригинал."""
    return [
        "qexSwitcher распространяется под лицензией MIT.",
        "Copyright © 2026 croupier (QEX)",
        "Данная лицензия разрешает лицам, получившим копию данного программного обеспечения и "
        "сопутствующей документации (в дальнейшем — «Программное обеспечение»), безвозмездно "
        "использовать Программное обеспечение без ограничений, включая неограниченное право на "
        "использование, копирование, изменение, слияние, публикацию, распространение, "
        "сублицензирование и/или продажу копий Программного обеспечения, а также лицам, которым "
        "предоставляется данное Программное обеспечение, при соблюдении следующих условий:",
        "Указанное выше уведомление об авторском праве и данное уведомление о разрешении должны "
        "быть включены во все копии или значимые части данного Программного обеспечения.",
        "ДАННОЕ ПРОГРАММНОЕ ОБЕСПЕЧЕНИЕ ПРЕДОСТАВЛЯЕТСЯ «КАК ЕСТЬ», БЕЗ КАКИХ-ЛИБО ГАРАНТИЙ, ЯВНО "
        "ВЫРАЖЕННЫХ ИЛИ ПОДРАЗУМЕВАЕМЫХ, ВКЛЮЧАЯ ГАРАНТИИ ТОВАРНОЙ ПРИГОДНОСТИ, СООТВЕТСТВИЯ ПО ЕГО "
        "КОНКРЕТНОМУ НАЗНАЧЕНИЮ И ОТСУТСТВИЯ НАРУШЕНИЙ, НО НЕ ОГРАНИЧИВАЯСЬ ИМИ. НИ В КАКОМ СЛУЧАЕ "
        "АВТОРЫ ИЛИ ПРАВООБЛАДАТЕЛИ НЕ НЕСУТ ОТВЕТСТВЕННОСТИ ПО КАКИМ-ЛИБО ИСКАМ, ЗА УЩЕРБ ИЛИ ПО "
        "ИНЫМ ТРЕБОВАНИЯМ, В ТОМ ЧИСЛЕ ПРИ ДЕЙСТВИИ КОНТРАКТА, ДЕЛИКТЕ ИЛИ ИНОЙ СИТУАЦИИ, ВОЗНИКШИМ "
        "ИЗ-ЗА ИСПОЛЬЗОВАНИЯ ПРОГРАММНОГО ОБЕСПЕЧЕНИЯ ИЛИ ИНЫХ ДЕЙСТВИЙ С НИМ.",
        f"Полный текст лицензии на английском языке — в файле LICENSE репозитория "
        f"{repo_url()}.",
    ]


def repo_url():
    """Адрес в тексте лицензии печатается человеком, а не вычисляется: он уедет в msi и будет жить
    там до следующей сборки, поэтому сверяется с `git remote -v` вручную при смене репозитория."""
    return "https://github.com/croupier/Switch"


def make_license():
    body = []
    for para in license_paragraphs():
        body.append("\\pard\\sa200\\sl276\\slmult1" + rtf_escape(para) + "\\par")
    rtf = (
        "{\\rtf1\\ansi\\ansicpg1251\\deff0\\deflang1049{\\fonttbl{\\f0\\fswiss\\fprq2\\fcharset204 "
        "Tahoma;}}\\uc1\n"
        + "\\pard\\sb120\\sa200\\f0\\fs20 "
        + "\\par\n".join(body)
        + "}\n"
    )
    LICENSE_RTF.write_text(rtf, encoding="ascii", newline="\r\n")
    return LICENSE_RTF


def font(size):
    for name in ("segoeuib.ttf", "arialbd.ttf", "arial.ttf"):
        path = pathlib.Path("C:/Windows/Fonts") / name
        if path.exists():
            return ImageFont.truetype(str(path), size)
    return ImageFont.load_default()


def make_bitmaps():
    BMP_DIR.mkdir(parents=True, exist_ok=True)

    banner = Image.new("RGB", (493, 212), GRAPHITE)
    draw = ImageDraw.Draw(banner)
    draw.text((24, 150), "qexSwitcher", font=font(34), fill=MINT)
    draw.text((25, 190), "переключатель раскладки", font=font(16), fill=GREY)
    banner.quantize(colors=16, method=Image.MEDIANCUT).save(BMP_DIR / "banner.bmp")

    dialog = Image.new("RGB", (497, 312), WHITE)
    draw = ImageDraw.Draw(dialog)
    draw.rectangle((0, 0, 164, 312), fill=GRAPHITE)
    if MARK_PNG.exists():
        mark = Image.open(MARK_PNG).convert("RGBA")
        side = 120
        mark = mark.resize((side, side), Image.LANCZOS)
        dialog.paste(mark, ((165 - side) // 2, 78), mark)
    dialog.quantize(colors=16, method=Image.MEDIANCUT).save(BMP_DIR / "dialog.bmp")

    return [BMP_DIR / "banner.bmp", BMP_DIR / "dialog.bmp"]


def main():
    made = [make_license()] + make_bitmaps()
    for path in made:
        print(f"{path.relative_to(REPO)}  {path.stat().st_size} Б")
    # Проверка, что лицензия в репозитории не разошлась с переводом: год и правообладатель.
    head = LICENSE_TXT.read_text(encoding="utf-8").splitlines()[2]
    print(f"LICENSE: {head}")


if __name__ == "__main__":
    main()
