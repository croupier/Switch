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


if __name__ == "__main__":
    main()
