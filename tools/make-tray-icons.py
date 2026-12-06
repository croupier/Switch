# Генератор иконок для трея.
#
# Зачем скрипт в репозитории: `.rgba` — это сырые байты, их не открыть глазами. Здесь исходник, по
# которому они получаются, и его же результат можно пересобрать после любой правки цвета.
#
#   python tools/make-tray-icons.py
#
# Результат: crates/app/assets/tray-on.rgba и tray-off.rgba — ровно 32*32*4 байта RGBA, их читает
# `include_bytes!` в crates/app/src/tray.rs. Превью для глаз — .sandbox/tray-*.png (в git не входит).
#
# Почему фон целиком непрозрачный (alpha = 255 у каждого пикселя): muda переводит RGBA в HICON
# вызовом CreateIcon, где AND-маска — один байт на пиксель вместо положенных одного бита. Windows
# читает только первые 128 байт маски, то есть решение «прозрачно/нет» для целого ряда берётся по
# альфе первых строк. С прозрачными полями это выгрызает куски картинки. При альфе 255 везде маска
# нулевая и иконка показывается ровно так, как нарисована.
#
# Рисунок (вариант V2 из листа .sandbox/tray-diag-sheet.png, выбран живым просмотром 2026-12-06):
# «а» в левом верхнем углу, «f» в правом нижнем, между ними двойная стрелка по той же диагонали.
# Смысл читается без подписи: одна раскладка на другую. Буквы белые, а не мятовые — на 16 пикселях
# реального трея белые различимы (в угловой зоне остаётся 14 пикселей, отличающихся от фона, против
# 11 у мятовых), а цвет стрелки уже несёт состояние.
from PIL import Image, ImageDraw, ImageFont

# Итоговый размер. Windows покажет его в 16 пикселей при масштабе 100 % и в 20 при 125 %.
SIZE = 32
# Суперсэмплинг: рисуем в 4 раза крупнее и уменьшаем LANCZOS — примитивы Pillow не сглаживают сами.
SCALE = 4

BG = (16, 23, 32, 255)            # фон-плашка: общий для обоих состояний, чтобы иконка не «прыгала»
LETTER = (251, 250, 244, 255)     # буквы: почти белый, тот же тон, что у карточки бренд-знака
ON_ARROW = (61, 220, 130, 255)    # мятная стрелка — перекодировка работает
OFF_ARROW = (240, 176, 32, 255)   # та же стрелка, но жёлтая: состояние видно по цвету без штриха
SLASH = (226, 68, 68, 255)        # красный перечёркивающий штрих поверх стрелки
SLASH_HALO = BG                   # «разрыв» под штрихом: цвет фона, а не чёрный

# Шрифт букв берём из системных: на 32 пикселях важна форма, а не гарнитура, поэтому первый
# найденный из списка. Segoe UI стоит везде начиная с Windows 7, DejaVu — из matplotlib-окружений.
FONT_CANDIDATES = (
    "C:\\Windows\\Fonts\\segoeui.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
    "C:\\Windows\\Fonts\\DejaVuSans.ttf",
)
LETTER_SIZE = 12.0     # кегль в единицах макета, то есть 48 px на большом холсте
LETTER_POS = (("a", (1.8, 0.8)), ("f", (24.4, 21.4)))   # левый верхний и правый нижний углы

# Геометрия стрелки: концы на (9.2, 9.2) и (22.8, 22.8) — не ближе 9 единиц к краю, иначе наконечник
# залезает в букву. hl — длина наконечника, hw — ПОЛОВИНА основания (не вся ширина: при 5.2 наконечник
# превращался в пятно).
ARROW_A = (9.2, 9.2)
ARROW_B = (22.8, 22.8)
ARROW_SHAFT = 2.6
ARROW_HEAD_LEN = 4.4
ARROW_HEAD_HALF = 2.6


def u(v):
    """Единицы макета (32 пикселя) -> пиксели большого холста."""
    return v * SCALE


def font(size):
    import os

    for path in FONT_CANDIDATES:
        if os.path.exists(path):
            return ImageFont.truetype(path, int(u(size)))
    raise SystemExit("не найден ни один шрифт из " + ", ".join(FONT_CANDIDATES))


def key(d):
    """Плашка на весь холст: скругление маленькое, на 16 пикселях оно всё равно исчезает."""
    d.rounded_rectangle([u(0.5), u(0.5), u(31.5), u(31.5)], radius=u(4), fill=BG, outline=BG)


def arrow(d, color):
    """Двойная стрелка по диагонали «а» -> «f»: стержень плюс два треугольных наконечника."""
    ax, ay = ARROW_A
    bx, by = ARROW_B
    dx, dy = bx - ax, by - ay
    ln = (dx * dx + dy * dy) ** 0.5
    dx, dy = dx / ln, dy / ln          # единичный вектор вдоль стрелки
    px, py = -dy, dx                   # и ему перпендикулярный — для основания наконечника
    w = int(u(ARROW_SHAFT))
    s0 = (ax + dx * ARROW_HEAD_LEN, ay + dy * ARROW_HEAD_LEN)
    s1 = (bx - dx * ARROW_HEAD_LEN, by - dy * ARROW_HEAD_LEN)
    d.line([u(s0[0]), u(s0[1]), u(s1[0]), u(s1[1])], fill=color, width=w)
    for tip, sign in ((ARROW_A, 1), (ARROW_B, -1)):
        hx, hy = tip[0] + dx * ARROW_HEAD_LEN * sign, tip[1] + dy * ARROW_HEAD_LEN * sign
        c1 = (hx + px * ARROW_HEAD_HALF, hy + py * ARROW_HEAD_HALF)
        c2 = (hx - px * ARROW_HEAD_HALF, hy - py * ARROW_HEAD_HALF)
        d.polygon([(u(tip[0]), u(tip[1])), (u(c1[0]), u(c1[1])), (u(c2[0]), u(c2[1]))], fill=color)


def letters(d):
    """Буквы по углам. getbbox сдвигает глиф за счёт верхних межстрочных, поэтому координаты
    считаем от него, а не от точки текста: иначе «a» уезжала бы вниз на треть кегля."""
    f = font(LETTER_SIZE)
    for ch, pos in LETTER_POS:
        box = f.getbbox(ch)
        d.text((u(pos[0]) - box[0], u(pos[1]) - box[1]), ch, font=f, fill=LETTER)


def slash(d):
    """Перечёркивающий штрих поперёк стрелки: сначала «канавка» цветом фона, поверх красная линия.

    Вдоль диагонали штрих класть нельзя — он сливается со стержнем и вместо «выключено» читается
    как «стрелка другого цвета». Замер по пикселям: 49 красных на поперечной диагонали против 7 на
    продольной.
    """
    d.line([u(24.6), u(8.2), u(8.2), u(24.6)], fill=SLASH_HALO, width=int(u(4.0)))
    d.line([u(24.6), u(8.2), u(8.2), u(24.6)], fill=SLASH, width=int(u(2.4)))


def build(off):
    """Одно состояние иконки: плашка, диагональная стрелка, буквы, а на паузе ещё штрих."""
    img = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    key(d)
    arrow(d, OFF_ARROW if off else ON_ARROW)
    letters(d)
    if off:
        slash(d)
    small = img.resize((SIZE, SIZE), Image.LANCZOS)
    # Принудительно глушим альфу: см. шапку файла, полупрозрачность здесь ломает маску.
    small.putalpha(255)
    return small


def main():
    import os

    here = os.path.dirname(os.path.abspath(__file__))
    root = os.path.dirname(here)
    assets = os.path.join(root, "crates", "app", "assets")
    preview = os.path.join(root, ".sandbox")
    os.makedirs(assets, exist_ok=True)
    os.makedirs(preview, exist_ok=True)
    for name, off in (("tray-on", False), ("tray-off", True)):
        icon = build(off)
        raw = os.path.join(assets, f"{name}.rgba")
        with open(raw, "wb") as fh:
            fh.write(icon.tobytes())
        # Превью увеличиваем NEAREST, а не LANCZOS: цель — увидеть ровно те пиксели, что уедут в
        # иконку, а не «красивую» размытую версию того же рисунка.
        icon.resize((SIZE * 4, SIZE * 4), Image.NEAREST).save(
            os.path.join(preview, f"{name}.png")
        )
        icon.resize((16, 16), Image.LANCZOS).resize((48, 48), Image.NEAREST).save(
            os.path.join(preview, f"{name}-16.png")
        )
        print(f"{raw}: {os.path.getsize(raw)} байт")


if __name__ == "__main__":
    main()
