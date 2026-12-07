# Генератор иконок для трея (пререлиз Windows, 2026-12-05).
#
# Зачем скрипт в репозитории: `.rgba` — это сырые байты, их не открыть глазами. Здесь исходник, по
# которому они получаются, и его же результат можно пересобрать после любой правки цвета.
#
#   python tools/make-tray-icons.py
#
# Результат: crates/app/assets/tray-on.rgba и tray-off.rgba — ровно 32*32*4 байта RGBA, их читает
# `include_bytes!` в crates/app/src/tray.rs. Превью для глаз — .sandbox/tray-*.png (в git не входит).
#
# Второй набор той же программы — tray-mac-on.rgba и tray-mac-off.rgba: те же 32*32*4, но с
# прозрачным фоном и чёрным силуэтом. Он нужен macOS, где иконка строки состояния — template image
# (см. `mac_glyph`), и непрозрачный фон Windows-варианта выглядел бы как залитый квадрат.
# Превью для них — .sandbox/tray-mac-*-light.png и -dark.png: подложка имитирует светлую и тёмную
# панель, потому что перекрашивает их уже AppKit.
#
# Почему фон целиком непрозрачный (alpha = 255 у каждого пикселя): muda переводит RGBA в HICON
# вызовом CreateIcon, где AND-маска — один байт на пиксель вместо положенных одного бита. Windows
# читает только первые 128 байт маски, то есть решение «прозрачно/нет» для целого ряда берётся по
# альфе первых строк. С прозрачными полями это выгрызает куски картинки. При альфе 255 везде маска
# нулевая и иконка показывается ровно так, как нарисована.
from PIL import Image, ImageDraw

# Итоговый размер. Windows покажет его в 16 пикселей при масштабе 100 % и в 20 при 125 %, поэтому
# рисунок делаем простым и контрастным: две буквы-стрелки сюда не влезут.
SIZE = 32
# Суперсэмплинг: рисуем в 4 раза крупнее и уменьшаем LANCZOS — примитивы Pillow не сглаживают сами.
SCALE = 4

BG = (16, 23, 32, 255)        # фон-плашка: общий для обоих состояний, чтобы иконка не «прыгала»
ON_ARROW = (61, 220, 130, 255)   # зелёная двойная стрелка — перекодировка работает
OFF_ARROW = (240, 176, 32, 255)  # та же стрелка, но жёлтая: состояние видно по цвету без штриха
SLASH = (226, 68, 68, 255)        # красный перечёркивающий штрих поверх стрелки
SLASH_HALO = BG                   # «разрыв» под штрихом: цвет фона, а не чёрный
INK = (0, 0, 0, 255)              # macOS: цвет силуэта не важен, считает только альфа-канал

def u(v):
    """Единицы макета (32 пикселя) -> пиксели большого холста."""
    return v * SCALE


def key(d):
    """Плашка на весь холст: скругление маленькое, на 16 пикселях оно всё равно исчезает."""
    d.rounded_rectangle([u(0.5), u(0.5), u(31.5), u(31.5)], radius=u(4), fill=BG, outline=BG)


def arrow(d, color):
    """Двойная горизонтальная стрелка ⇄ — жест «поменять раскладку»."""
    shaft = (u(9.0), u(14.4), u(23.0), u(17.6))
    left_head = [(u(6.4), u(16.0)), (u(12.6), u(9.2)), (u(12.6), u(22.8))]
    right_head = [(u(25.6), u(16.0)), (u(19.4), u(9.2)), (u(19.4), u(22.8))]
    d.rectangle(shaft, fill=color)
    d.polygon(left_head, fill=color)
    d.polygon(right_head, fill=color)


def slash(d):
    """Перечёркивающий штрих: сначала «канавка» цветом фона, поверх — красная линия.

    Ширина канавки подобрана по превью: при 6 единицах она разрезала стрелку на четыре ошмётка, и
    на 16 пикселях вместо «выключено» получалась каша.
    """
    d.line([u(7.0), u(7.0), u(25.0), u(25.0)], fill=SLASH_HALO, width=int(u(4.2)))
    d.line([u(7.0), u(7.0), u(25.0), u(25.0)], fill=SLASH, width=int(u(2.6)))


def build(off):
    """Одно состояние иконки: плашка, стрелка, а на паузе ещё перечёркивающий штрих."""
    img = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    key(d)
    arrow(d, OFF_ARROW if off else ON_ARROW)
    if off:
        slash(d)
    small = img.resize((SIZE, SIZE), Image.LANCZOS)
    # Принудительно глушим альфу: см. шапку файла, полупрозрачность здесь ломает маску.
    small.putalpha(255)
    return small


def arrow_thick(d, color):
    """Та же двойная стрелка, но крупнее и жирнее — для монохромного силуэта.

    Windows-версия лежит на плашке и различает состояния цветом, поэтому там достаточно тонкой
    стрелки. В template-режиме цвета нет, и на 16 пунктах тонкая стрелка плюс канавка под штрихом
    давали три отдельных ошмётка (замер превью 02:04): силуэт пришлось поднять с 3.2 до 5.2 единиц
    в толщину стержня и раздвинуть наконечники.
    """
    shaft = (u(8.0), u(13.4), u(24.0), u(18.6))
    left_head = [(u(5.0), u(16.0)), (u(12.2), u(8.4)), (u(12.2), u(23.6))]
    right_head = [(u(27.0), u(16.0)), (u(19.8), u(8.4)), (u(19.8), u(23.6))]
    d.rectangle(shaft, fill=color)
    d.polygon(left_head, fill=color)
    d.polygon(right_head, fill=color)


def mac_glyph(off):
    """Одно состояние для macOS: только силуэт, фон прозрачный.

    На macOS иконка строки состояния — template image: AppKit берёт из неё одну альфу и перекрашивает
    сам (чёрный на светлой панели, белый на тёмной). Поэтому плашка `key()` здесь запрещена — с ней
    непрозрачный фон Windows-варианта выглядел бы как залитый квадрат. Состояния различаются
    формой: на паузе поверх стрелки идёт перечёркивающий штрих.
    """
    img = Image.new("RGBA", (SIZE * SCALE, SIZE * SCALE), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    arrow_thick(d, INK)
    if off:
        # ImageDraw на RGBA пишет пиксели заменяя, без смешивания, поэтому (0, 0, 0, 0) честно
        # пробивает дырку. Ширина канавки — 3.4 единицы: при 4.2 стрелка рассыпалась на куски.
        d.line([u(6.0), u(6.0), u(26.0), u(26.0)], fill=(0, 0, 0, 0), width=int(u(3.4)))
        d.line([u(6.0), u(6.0), u(26.0), u(26.0)], fill=INK, width=int(u(2.4)))
    small = img.resize((SIZE, SIZE), Image.LANCZOS)
    return small


def proof(img, dark):
    """Превью «как это увидит панель»: альфа поверх светлой или тёмной подложки.

    Нужен потому, что в template-режиме цвет рисунка не важен, а вот толщина штриха — да. На
    светлой подложке силуэт чёрный, на тёмной белый, как это делает macOS.
    """
    plate = (246, 246, 248, 255) if not dark else (38, 38, 40, 255)
    out = Image.new("RGBA", img.size, plate)
    ink = Image.new("RGBA", img.size, (0, 0, 0, 255) if not dark else (255, 255, 255, 255))
    out.paste(ink, (0, 0), img.split()[3])
    return out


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
        print(f"{raw}: {os.path.getsize(raw)} байт")
    for name, off in (("tray-mac-on", False), ("tray-mac-off", True)):
        glyph = mac_glyph(off)
        raw = os.path.join(assets, f"{name}.rgba")
        with open(raw, "wb") as fh:
            fh.write(glyph.tobytes())
        for dark in (False, True):
            tag = "dark" if dark else "light"
            proof(glyph, dark).resize((SIZE * 4, SIZE * 4), Image.NEAREST).save(
                os.path.join(preview, f"{name}-{tag}.png")
            )
        # Прозрачность в файле проверяем числом: если альфа nonzero везде, это снова плашка.
        opaque = sum(1 for a in glyph.tobytes()[3::4] if a > 250)
        print(f"{raw}: {os.path.getsize(raw)} байт, пикселей почти непрозрачных: {opaque} из {SIZE * SIZE}")


if __name__ == "__main__":
    main()
