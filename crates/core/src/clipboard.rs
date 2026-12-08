//! Буфер обмена и конвейер «выделил → перекодировал → вставил».
//!
//! Ядро не знает ни Win32, ни X11: здесь только договоренность о трёх вещах — что лежит в буфере,
//! как положить в него текст и как нажать Ctrl+C/Ctrl+V. Сам порядок шагов (пользовательская
//! схема 1.1–1.5) живёт в [`recode_selection`] и потому проверяется тестом на подставном буфере,
//! без GUI и без фокуса.
//!
//! Главное ограничение, из которого растёт весь алгоритм: **Ctrl+C в консоли убивает процесс**, а
//! не копирует выделение. Поэтому сначала гейт окна (см. этап про фокус в платформенном слое), и
//! только потом любые симуляции нажатий.

use std::time::Duration;

use crate::input::BackendError;
use crate::recode::{recode, recode_smart};

/// Тип содержимого буфера. Его снимают по перечню форматов **до** снимка байт: от типа зависит,
/// что вообще имеет смысл копировать и чем потом восстанавливать буфер. Ядро тип не вычисляет —
/// оно только переносит его между шагами конвейера и в журнал.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BufferKind {
    /// Ни текста, ни картинки, ни файлов: формально пустой буфер.
    #[default]
    Empty,
    /// Только текст (служебные спутники вроде локали в счёт не идут).
    Text,
    /// Есть изображение — растровое или векторное.
    Image,
    /// Есть список файлов, скопированный из проводника.
    Files,
    /// Несколько видов содержимого сразу: самый осторожный случай.
    Mixed,
}

impl BufferKind {
    /// Короткое имя для журнала: человек должен видеть, чем мы решили рисковать.
    pub fn label(self) -> &'static str {
        match self {
            Self::Empty => "пусто",
            Self::Text => "текст",
            Self::Image => "картинка",
            Self::Files => "файлы",
            Self::Mixed => "смешанный",
        }
    }
}

/// Что лежит в буфере в момент взгляда.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Peek {
    /// Текст (`CF_UNICODETEXT` и аналоги). `None` — текстового формата в буфере нет.
    pub text: Option<String>,
    /// Названия остальных форматов: картинка, файлы, HTML. Нужны для журнала и для решения,
    /// стоит ли вообще рисковать; отказываемся мы только по [`Backup::lost`].
    pub extra: Vec<String>,
    /// Буфер помечен как «скопирована строка целиком, выделения не было». Отличает ли формат-метка
    /// line-copy от настоящего выделения — знает платформенный слой, ядро читает только флаг.
    /// См. [`Outcome::WholeLine`].
    pub whole_line: bool,
    /// Тип содержимого по тому же перечню форматов, что и `extra`.
    pub kind: BufferKind,
}

/// Результат снимка буфера: что удалось скопировать целиком, а что нет.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Backup {
    /// Названия форматов, байты которых мы сохранили и сможем вернуть.
    pub captured: Vec<String>,
    /// Названия форматов, которые прочесть не удалось (например, GDI-битмап вместо блока памяти).
    pub lost: Vec<String>,
    /// Подмножество [`Backup::lost`]: форматы, без которых буфер перестал бы быть тем содержимым,
    /// которое в него положил пользователь, — картинка, список файлов, rich text, HTML. Разница с
    /// просто `lost` решает всё: служебные метки выделения (у Notepad++ и Visual Studio это
    /// `MSDEVLineSelect` и `VisualStudioEditorOperationsLineCutCopyClipboardTag`) прочесть нельзя
    /// в принципе — их значение лежит в самой ручке, а не в блоке памяти, — но текст от этого не
    /// перестаёт быть текстом. Требовать их возврата означало бы запретить перекодировку в самых
    /// обычных редакторах кода.
    pub lost_content: Vec<String>,
    /// Тип буфера, определённый по перечню форматов до чтения байт. По нему платформенный слой и
    /// решает, чем восстанавливать: текст — текстом, картинку — блоками `CF_DIB`, потому что
    /// битмап-ручку мы не копируем намеренно.
    pub kind: BufferKind,
}

impl Backup {
    /// Можно ли вообще трогать буфер: да, если потеряно только служебное.
    pub fn is_safe_to_replace(&self) -> bool {
        self.lost_content.is_empty()
    }
}

/// Доступ к буферу обмена. Реализация живёт в платформенном слое.
pub trait Clipboard {
    /// Посмотреть содержимое, ничего не меняя.
    fn peek(&mut self) -> Result<Peek, BackendError>;

    /// Запомнить ВЕСЬ буфер, чтобы потом вернуть его байт в байт. Снимок хранит сама реализация:
    /// это набор блоков памяти, и протаскивать его через `dyn Clipboard` в типе нельзя.
    /// Повторный вызов перезаписывает предыдущий снимок.
    fn snapshot(&mut self) -> Result<Backup, BackendError>;

    /// Вернуть буфер к последнему снимку. Без снимка — молчаливый отказ: выдумывать содержимое мы не вправе.
    fn restore(&mut self) -> Result<(), BackendError>;

    /// Положить текст, заменив всё, что было.
    fn set_text(&mut self, text: &str) -> Result<(), BackendError>;

    /// Дождаться содержимого, отличного от `before`. Возвращает `None`, если за отведённое время
    /// буфер не изменился: значит Ctrl+C ничего не скопировал — выделения нет. Возвращаем весь
    /// взгляд, а не только текст: по [`Peek::whole_line`] видно, что приложение скопировало строку
    /// целиком, хотя пользователь ничего не выделял.
    fn wait_change(&mut self, before: &Option<String>) -> Result<Option<Peek>, BackendError>;
}

/// Нажатия, которые ядро просит сделать, но не умеет делать само.
pub trait Hotkeys {
    fn copy(&mut self) -> Result<(), BackendError>;
    fn paste(&mut self) -> Result<(), BackendError>;
    /// Выделить последнее слово: одно нажатие «назад на слово» от каретки с зажатым модификатором.
    ///
    /// Нужен, когда выделения нет, а перекодировать пользователь просит: так работает Punto
    /// Switcher. После вставки выделение мы НЕ возвращаем: каретка остаётся в её конце, и следующий
    /// хоткей найдёт это же слово заново — тем же аккордом, через путь фолбэка ниже.
    ///
    /// Способ целиком забота платформы: ядро не знает ни про какие клавиши, только про то, что
    /// после этого вызова каретка стоит в конце слова, а начало слова выделено.
    fn select_word(&mut self) -> Result<(), BackendError>;
}

/// Чем закончился конвейер. Каждый вариант — отдельная строка в журнале, потому что пользователю
/// важно отличать «нет выделения» от «буфер не восстановить» и от «перекодировать нечего».
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Текст перекодирован и вставлен, буфер возвращён к снимку.
    Done { from: String, to: String },
    /// Потеряны форматы-содержимое: вернули бы буфер хуже, чем взяли. Не трогали ничего.
    NotRestorable(Vec<String>),
    /// После Ctrl+C буфер не изменился — выделения нет (или приложение не поддерживает копирование).
    NoSelection,
    /// Выделения тоже нет, но буфер всё равно изменился: Ctrl+C без выделения в редакторах кода
    /// копирует **строку целиком** вместе с переводом, и по одному только тексту это выглядит как
    /// настоящее выделение. Вставка такого текста не заменяла бы ничего, а дописывала бы строку
    /// рядом — ровно то удвоение, которое пользователь видел в Notepad++. Шаг 1.3 по схеме: если
    /// выделения нет, ничего не трогаем.
    WholeLine(String),
    /// Копирование сработало, но в тексте нет ни одного символа из таблицы: вставка ничего бы не
    /// изменила, поэтому оставляем как есть — пользователь только что сам скопировал этот текст.
    NothingToRecode(String),
}

/// Короткий вид строки для журнала: длинные выделения в логи не просим.
fn preview(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_string();
    }
    let head: String = text.chars().take(limit).collect();
    format!("{head}… (всего {count})")
}

impl std::fmt::Display for Outcome {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Done { from, to } => write!(
                f,
                "готово: «{}» → «{}», буфер возвращён из снимка",
                preview(from, 40),
                preview(to, 40)
            ),
            Self::NotRestorable(lost) => write!(
                f,
                "буфер не восстановить полностью ({}), поэтому не трогали ничего",
                lost.join(", ")
            ),
            Self::NoSelection => write!(f, "выделения нет: после Ctrl+C буфер не изменился"),
            Self::WholeLine(text) => write!(
                f,
                "выделения нет: Ctrl+C скопировал строку целиком «{}», вставка удвоила бы её",
                preview(text, 40)
            ),
            Self::NothingToRecode(text) => write!(
                f,
                "перекодировать нечего: «{}» остался как есть",
                preview(text, 40)
            ),
        }
    }
}

/// Сколько раз максимум расширить выделение на слово в умном режиме. Замер живого набора
/// «моя k.,jdm»: 4 тапа до пробела. Десять — с запасом на фразу из коротких слов; больше не нужно,
/// потому что дальше человек уже читает чужую строку, а не своё опечаточное слово.
const MAX_EXPAND: usize = 10;

/// Сколько раз повторить тап «выделить слово», если буфер после него не изменился.
///
/// Между нашим аккордом и Ctrl+C проходит меньше 50 мс (замер живого прогона 2026-12-07: тап в
/// `34.416`, копия в `34.463`), и приложение не всегда успевает сдвинуть выделение. Копия тогда
/// приносит СТАРОЕ содержимое, а цикл расширения понимает «буфер не изменился» как «упёрлись в
/// начало строки» — и проход заканчивается на одном хвосте из пробелов: человек видит, как
/// выделение поползло, и ничего не происходит.
const WORD_RETRY: usize = 2;

/// Пауза перед повтором тапа: за это же время обычный аккорд успевает дойти до приложения.
const WORD_RETRY_PAUSE: Duration = Duration::from_millis(120);

/// Есть ли в набранном граница между словами. Пробел, тап, перевод строки и невидимка — да: за
/// перевод строки не расширяемся, но сам он возвращается при вставке байт в байт (см. [`head_of`]).
///
/// Пробел в КОНЦЕ границей не считается. Если после слова стоит пробел, первый тап «выделить слово»
/// приносит слово с хвостом или один хвост, и по пробелу на конце мы остановились бы, так и не
/// добрав слово: «моя k.,jdm » перекодалось бы в «моя k.,овь » вместо «моя любовь ».
fn has_word_gap(text: &str) -> bool {
    head_of(text).chars().any(is_boundary)
}

/// Символы нулевой ширины, которые Chromium ставит на концах строк в редактируемых полях:
/// U+200B Zero Width Space в конце каждой строки contenteditable, U+200C/U+200D джойнеры,
/// U+2060 Word Joiner и U+FEFF BOM. `char::is_whitespace` их НЕ считает пробелами: по Unicode
/// у них White_Space = No, хотя на экране это пустота.
///
/// Из-за этого на новой строке тап приносил «ыфвф \r\n\u{200b}»: хвост не обрезался, «последним
/// словом» оказывался сам невидимка, перекодировка от него отказывалась, и человек видел растущее
/// выделение без замены (замер `app/switch.log` 2026-12-08 05:02:42–05:03:32, поле чата Qoder).
fn is_zero_width(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{2060}' | '\u{feff}'
    )
}

/// Граница слова: обычный пробел, перевод строки или невидимка.
fn is_boundary(ch: char) -> bool {
    ch.is_whitespace() || is_zero_width(ch)
}

/// Набранное без хвостовых пробелов и невидимок. Хвост не идёт ни в поиск слова, ни в
/// перекодировку, но при вставке обязан вернуться байт в байт: пробел после слова человек
/// поставил сам, а невидимку поставило приложение.
fn head_of(text: &str) -> &str {
    text.trim_end_matches(is_boundary)
}

/// Границы `[начало, конец)` последнего слова в набранном. Хвостовые пробелы и невидимки в слово
/// не входят: иначе перекодировка получила бы пустой кусок и молча ничего не сделала бы. `None` —
/// текст состоит из одних пробелов и невидимок.
fn last_token(text: &str) -> Option<(usize, usize)> {
    let mut done: Option<(usize, usize)> = None;
    let mut start: Option<usize> = None;
    for (i, ch) in text.char_indices() {
        if is_boundary(ch) {
            // Присваиваем только когда слово реально закрылось: второй пробел подряд обнулил бы
            // уже найденное слово, и «a  » осталось бы без токена.
            if let Some(s) = start.take() {
                done = Some((s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    // Незакрытый токен на момент конца строки и есть последний: проверять его ПЕРВЫМ, иначе `or`
    // вернёт `done` — слово, которое закончилось на первом пробеле слева.
    start.map(|s| (s, text.len())).or(done)
}

/// Полная схема: снимок → Ctrl+C → дождаться изменения → перекодировать → положить текст →
/// Ctrl+V → подождать `settle` → вернуть снимок.
///
/// `settle` — время между вставкой и возвратом снимка. Приложение читает буфер и вставляет текст
/// не в ту же миллисекунду, что получила нажатие, и если мы перепишем буфер раньше, чем оно его
/// прочитает, вставится старое содержимое вместо перекодированного. По этой причине пауза вынесена в
/// настройку запуска: её минимальную величину для конкретного приложения должно показывать
/// измерение, а не константа в коде.
///
/// Буфер возвращаем из снимка на успешном пути — и ещё на отказе, если наш же Ctrl+C уже успел
/// изменить буфер (пункт 2.1 аудита 2026-12-06): иначе там остаётся строка нашей копии, которую
/// человек не просил. Если же за весь проход буфер не двинулся, возврат был бы порчей: в нём лежит
/// то, что человек положил сам, и стирать это нельзя.
///
/// Отдельный случай — «перекодировать нечего» при живом выделении пользователя: буфер не трогаем,
/// потому что содержимое в нём совпадает с тем, что человек только что сам скопировал.
///
/// `word_fallback` — разрешение выделить последнее слово самому. Рабочий поток даёт его обоим
/// правилам: одиночному и двойному, потому что человек ждёт от двойного нажатия того же результата,
/// а не молчания (см. `deliver` в `crates/app/src/main.rs`). Снимок буфера при этом остаётся
/// **один** на весь проход: второй снимок зафиксировал бы буфер уже испорченным первой
/// попыткой (Ctrl+C без выделения в редакторах кода кладёт строку целиком), и восстановить
/// содержимое пользователя было бы нечем.
///
/// `smart` — умная замена (галочка трея). Меняет только то, как ведём себя БЕЗ выделения;
/// выделение, которое человек сделал сам, остаётся вне её действия (см. последний абзац).
///
/// 1. Без выделения тапаем «выделить слово» не один раз, а пока в набранном не появится граница
///    слова или пока буфер не перестанет расти (упёрлись в начало строки). Так «моя k.,jdm»
///    берётся целиком за 4 тапа, а не одним словом.
/// 2. Наращенное переписывает [`recode_smart`] вместо [`recode`]: латинские куски правятся только
///    рядом с кириллицей, поэтому уже набранное правильно слово «моя» не превращается в «любя».
/// 3. Если расширение всё-таки захватило соседнее слева слово, переписывается только ПОСЛЕДНЕЕ
///    слово, остальное возвращается в точности как скопировано. Пробел слева означает, что человек
///    набрал предыдущее слово раньше и сам решит, нужно ли его править.
/// 4. Хвостовые пробелы, переводы строк и невидимки игнорируются в поиске слова, но вставляются
///    обратно:
///    тап по слову с хвостовым пробелом — это ещё не граница слова слева (см. [`has_word_gap`]),
///    а сам хвост человек набрал намеренно (см. [`head_of`]). Слово выше переводов строк тоже
///    перекодировается: к набранному «привет k.,jdm» с двумя переводами и пробелами после него
///    тапы добирают «k.,jdm», а переводы возвращаются как стояли — «привет любовь» с ними же.
///
/// Выделение самого человека расширять нельзя — человек выделил ровно то, что просил, и лишние
/// тапы переписали бы соседние слова. Перекодировать его тоже надо по-старому, целиком и одним
/// ходом: он выделил фрагмент, чтобы сменить раскладку, а не чтобы мы выбирали, какое слово
/// «правильное». На «ффф aaa» умный разбор оставил бы «ффф ффф», обычный — даёт «aaa ффф».
pub fn recode_selection(
    clipboard: &mut dyn Clipboard,
    keys: &mut dyn Hotkeys,
    settle: Duration,
    word_fallback: bool,
    smart: bool,
) -> Result<Outcome, BackendError> {
    // Пункт 5 аудита 2026-12-06: та же забота, что и в 2.1, только на отказе. Отказ `wait_change` —
    // живой случай (спор за буфер даёт `0x80070005`), и к нему наш Ctrl+C уже мог успеть лечь в
    // буфер: человек остаётся с нашей копией вместо своего содержимого. Поэтому любую ошибку после
    // нажатия Ctrl+C сопровождаем попыткой вернуть снимок.
    let mut copy_pressed = false;
    let out = recode_pass(
        clipboard,
        keys,
        settle,
        word_fallback,
        smart,
        &mut copy_pressed,
    );
    match out {
        Err(err) if copy_pressed => Err(match clipboard.restore() {
            Ok(()) => err,
            // Вторую ошибку прятать нельзя: если снимок не вернулся, буфер остался испорченным, и
            // человеку это надо видеть рядом с причиной сбоя.
            Err(restore) => BackendError::Clipboard(format!(
                "{err}; буфер остался с нашей копией, снимок не вернулся: {restore}"
            )),
        }),
        other => other,
    }
}

/// Один проход перекодировки без страховки на отказе: см. [`recode_selection`].
///
/// Отдельная функция затем, что выход по ошибке (`?`) в теле стоит в семи местах, и обвешивать
/// каждое из них ручным возвратом снимка — способ разойтись с реальностью при первой же правке.
fn recode_pass(
    clipboard: &mut dyn Clipboard,
    keys: &mut dyn Hotkeys,
    settle: Duration,
    word_fallback: bool,
    smart: bool,
    copy_pressed: &mut bool,
) -> Result<Outcome, BackendError> {
    let before = clipboard.peek()?;
    let backup = clipboard.snapshot()?;
    if !backup.is_safe_to_replace() {
        return Ok(Outcome::NotRestorable(backup.lost_content));
    }

    let mut baseline = before.text;
    // Сколько раз мы сами расширили выделение. Ноль — работает выделение пользователя.
    let mut taps = 0usize;
    // Последнее содержимое, набранное нашими тапами: на нём и встаём, когда буфер перестал расти.
    let mut ours: Option<String> = None;
    // Сколько повторов тапа мы уже истратили (см. [`WORD_RETRY`]). Сбрасывается на каждом росте
    // буфера: бюджет — на промах конкретного тапа, а не на весь проход.
    let mut retries = 0usize;
    // В буфере лежит текст, который положили МЫ (синтетический Ctrl+C), а не человек: значит на
    // отказе снимок возвращать обязаны, иначе останется строка нашей копии (пункт 2.1 аудита
    // 2026-12-06). Если за весь проход буфер не двинулся, возвращать нечего — и `restore` только
    // затёр бы то, что человек успел скопировать сам.
    let mut ours_in_buffer = false;

    let copied = loop {
        keys.copy()?;
        // С этого момента содержимое буфера может быть нашим: даже если прочитать его не удалось.
        *copy_pressed = true;
        // Чем закончилась эта попытка: `break` — текстом выделения, иначе — исходом «выделения
        // нет» / «строка целиком», который мы вернём, если сами ещё ничего не успели выделить.
        let failure = match clipboard.wait_change(&baseline)? {
            None => Outcome::NoSelection,
            Some(after) => {
                if after.text.is_some() {
                    ours_in_buffer = true;
                }
                // Отдельная проверка, а не «буфер не изменился»: строка без выделения приходит новым
                // текстом, и наивное сравнение принимает её за выделение. Отличает её метка line-copy
                // из платформенного слоя.
                match (after.text, after.whole_line) {
                    (None, _) => Outcome::NoSelection,
                    (Some(text), true) => Outcome::WholeLine(text),
                    (Some(text), false) => {
                        if taps == 0 {
                            break text;
                        }
                        ours = Some(text.clone());
                        retries = 0;
                        // Умный режим: граница слова слева ещё не найдена — тапаем дальше.
                        if smart && taps < MAX_EXPAND && !has_word_gap(&text) {
                            baseline = Some(text);
                            keys.select_word()?;
                            taps += 1;
                            continue;
                        }
                        break text;
                    }
                }
            }
        };
        if word_fallback && taps == 0 {
            keys.select_word()?;
            taps = 1;
            // Сравниваем следующую попытку с тем, что в буфере теперь: первая уже могла положить
            // туда строку целиком, и против старой базы любое содержимое выглядело бы «изменилось».
            baseline = clipboard.peek()?.text;
            continue;
        }
        // Наш тап мог не дойти до приложения (см. [`WORD_RETRY`]): буфер не вырос не потому, что
        // расширять некуда, а потому, что копия взяла старое выделение. Тапаем ещё раз; `taps` не
        // растёт — это повтор того же шага, а не новое расширение.
        if taps > 0 && retries < WORD_RETRY && matches!(failure, Outcome::NoSelection) {
            retries += 1;
            std::thread::sleep(WORD_RETRY_PAUSE);
            keys.select_word()?;
            continue;
        }
        // Буфер перестал расти, а пробела так и не появилось: значит каретка у начала строки и
        // набранное выше — всё слово целиком. Оно и идёт в перекодировку (в однословной строке
        // пробела нет по построению). `ours` заполняется только после нашего тапа, поэтому
        // отдельной проверки на `taps` здесь нет.
        if let Some(text) = ours.filter(|_| matches!(failure, Outcome::NoSelection)) {
            break text;
        }
        // Пункт 2.1 аудита 2026-12-06: до этого места доходит только отказ, и если наш Ctrl+C уже
        // успел положить в буфер текст, отказ обязан вернуть снимок. Раньше возврат стоял только на
        // успешном пути, и после связки «первая попытка скопировала строку целиком → тап ничего не
        // добавил» в буфере оставалась наша строка вместо того, что копировал человек.
        if ours_in_buffer {
            clipboard.restore()?;
        }
        return Ok(failure);
    };

    let recoded = match (smart, taps > 0) {
        // Наши тапы пересекли границу слова: по ТЗ делим набранное по пробелу и переписываем
        // только последнее слово, всё слева остаётся байт в байт. Иначе двухсловную латиницу
        // («dsvsvs sdfsf») `recode_smart` считал бы однородной и пускал в обычный `recode` —
        // слились бы оба слова.
        (true, true) => match last_token(head_of(&copied)) {
            Some((start, end)) => {
                // Смещение считано от head, поэтому хвостовые пробелы добавляем в конце отдельной
                // строкой: они не участвуют ни в поиске слова, ни в перекодировке.
                let head = head_of(&copied);
                let mut out = String::with_capacity(copied.len());
                out.push_str(&head[..start]);
                out.push_str(&recode_smart(&head[start..end]));
                out.push_str(&head[end..]);
                out.push_str(&copied[head.len()..]);
                out
            }
            None => copied.clone(),
        },
        // Выделение самого человека переписываем ЦЕЛИКОМ обычной заменой: на смешанном
        // «ффф aaa» умный разбор по словам оставил бы «ффф ффф», а человек просил «aaa ффф».
        _ => recode(&copied),
    };
    if recoded == copied {
        return Ok(Outcome::NothingToRecode(copied));
    }

    clipboard.set_text(&recoded)?;
    keys.paste()?;

    // Пауза перед возвратом снимка: часть приложений читает буфер и вставляет текст не в момент
    // нажатия, а чуть позже, и мгновенная перезапись отняла бы у них вставляемый текст.
    std::thread::sleep(settle);

    clipboard.restore()?;

    Ok(Outcome::Done {
        from: copied,
        to: recoded,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Backup, BufferKind, Clipboard, Hotkeys, Outcome, Peek, has_word_gap, head_of, last_token,
        recode_selection,
    };
    use crate::input::BackendError;
    use std::time::Duration;

    /// Сколько ждать между вставкой и возвратом снимка в тестах: тут нет настоящего приложения,
    /// берём ноль, чтобы прогон не спал.
    const SETTLE: Duration = Duration::ZERO;

    /// Буфер для тестов: содержимое задаётся руками, вызовы записываются по порядку.
    struct Fake {
        text: Option<String>,
        /// Прочие форматы в буфере — для журнала.
        extra: Vec<String>,
        /// Флаг «скопирована строка целиком» — то, что платформенный слой кладёт в
        /// [`Peek::whole_line`].
        whole_line: bool,
        /// Что положит в буфер симулированный Ctrl+C первой попытки. `None` — выделения нет.
        after_copy: Option<String>,
        /// Что положит в буфер Ctrl+C ВТОРОЙ попытки, после того как ядро попросило выделить
        /// последнее слово. Отдельное поле нужно затем, чтобы проверить перенумерацию базы
        /// сравнения: первая попытка уже успела испортить буфер, и на старой базе вторая дал бы
        /// ложное «изменилось».
        after_word: Option<String>,
        /// Очередь содержимого буфера для попыток, начиная со второй: так тестируется умное
        /// расширение, где каждое «выделить слово» приносит всё больше текста. `None` в очереди —
        /// «буфер не изменился», то есть каретка упёрлась в начало строки. Когда очередь пуста,
        /// работает [`Fake::after_word`].
        words: Vec<Option<String>>,
        /// Метка «скопирована строка целиком» для второй попытки; у первой своё поле [`Fake::whole_line`].
        word_whole_line: bool,
        /// Форматы, которые «не удалось прочесть». Встать конвейер обязан только на тех из них,
        /// что теряют содержимое, — для этого здесь отдельное поле, см. [`Fake::lost_content`].
        lost: Vec<String>,
        /// Потеря содержимого (картинка, файлы): по ней ядро не трогает буфер вовсе.
        lost_content: Vec<String>,
        /// Тип буфера, который сообщил бы платформенный слой. В `new()` считается по наличию
        /// текста, отдельным тестам можно выставить вручную.
        kind: BufferKind,
        /// Снимок, снятый по snapshot().
        saved: Option<String>,
        /// Какой вызов обязан отказаться: `peek`, `wait`, `set` или `restore`. По одному отказу на
        /// тест — это ошибочные ветки прохода (пункт 5 аудита 2026-12-06).
        fail: Option<&'static str>,
        /// Сколько раз ядро уже дожидалось изменения буфера: по нему `wait_change` понимает,
        /// первая это попытка (выделение пользователя) или вторая (слово, которое выделили сами).
        waits: usize,
        calls: Vec<String>,
    }

    impl Fake {
        fn new(text: Option<&str>) -> Self {
            Self {
                text: text.map(str::to_string),
                extra: Vec::new(),
                whole_line: false,
                after_copy: None,
                after_word: None,
                words: Vec::new(),
                word_whole_line: false,
                lost: Vec::new(),
                lost_content: Vec::new(),
                kind: if text.is_some() {
                    BufferKind::Text
                } else {
                    BufferKind::Empty
                },
                saved: None,
                fail: None,
                waits: 0,
                calls: Vec::new(),
            }
        }
    }

    impl Clipboard for Fake {
        fn peek(&mut self) -> Result<Peek, BackendError> {
            self.calls.push("peek".into());
            if self.fail == Some("peek") {
                return Err(BackendError::Clipboard("буфер занят".into()));
            }
            Ok(Peek {
                text: self.text.clone(),
                extra: self.extra.clone(),
                whole_line: self.whole_line,
                kind: self.kind,
            })
        }

        fn snapshot(&mut self) -> Result<Backup, BackendError> {
            self.calls.push("snapshot".into());
            self.saved = self.text.clone();
            Ok(Backup {
                captured: self
                    .text
                    .iter()
                    .map(|_| "CF_UNICODETEXT".to_string())
                    .collect(),
                lost: self.lost.clone(),
                lost_content: self.lost_content.clone(),
                kind: self.kind,
            })
        }

        fn restore(&mut self) -> Result<(), BackendError> {
            self.calls.push("restore".into());
            if self.fail == Some("restore") {
                return Err(BackendError::Clipboard("спор за буфер".into()));
            }
            self.text = self.saved.clone();
            Ok(())
        }

        fn set_text(&mut self, text: &str) -> Result<(), BackendError> {
            self.calls.push(format!("set:{text}"));
            if self.fail == Some("set") {
                return Err(BackendError::Clipboard("не дали занять буфер".into()));
            }
            self.text = Some(text.to_string());
            Ok(())
        }

        fn wait_change(&mut self, before: &Option<String>) -> Result<Option<Peek>, BackendError> {
            self.calls.push("wait".into());
            self.waits += 1;
            // Так ведёт себя настоящее приложение: по нашему Ctrl+C оно кладёт в буфер то, что
            // сейчас выделено. Первая попытка — выделение пользователя, вторая — слово, которое
            // мы попросили выделить сами; их содержимое и метки в тесте задаются раздельно.
            let (copied, whole_line) = if self.waits == 1 {
                (self.after_copy.clone(), self.whole_line)
            } else if !self.words.is_empty() {
                (self.words.remove(0), self.word_whole_line)
            } else {
                (self.after_word.clone(), self.word_whole_line)
            };
            if copied.is_some() && copied != *before {
                self.text = copied;
            }
            if self.fail == Some("wait") {
                // Так и бывает вживую: приложение успело положить выделение, а прочитать буфер нам
                // не дали. Значит содержимое уже наше, хотя мы этого и не видели.
                return Err(BackendError::Clipboard("спор за буфер".into()));
            }
            Ok((self.text != *before).then(|| Peek {
                text: self.text.clone(),
                extra: self.extra.clone(),
                whole_line,
                kind: self.kind,
            }))
        }
    }

    /// Нажатия подставные: изменение буфера имитирует [`Fake::wait_change`], здесь только порядок вызовов.
    struct Keys {
        calls: Vec<String>,
    }

    impl Keys {
        fn new() -> Self {
            Self { calls: Vec::new() }
        }
    }

    impl Hotkeys for Keys {
        fn copy(&mut self) -> Result<(), BackendError> {
            self.calls.push("copy".into());
            Ok(())
        }

        fn paste(&mut self) -> Result<(), BackendError> {
            self.calls.push("paste".into());
            Ok(())
        }

        fn select_word(&mut self) -> Result<(), BackendError> {
            self.calls.push("word".into());
            Ok(())
        }
    }

    #[test]
    fn happy_path_restores_the_backup_after_paste() {
        let mut cb = Fake::new(Some("старый буфер"));
        // Симулируем то, что делает приложение по Ctrl+C: кладёт выделение в буфер.
        cb.after_copy = Some("ghbdtn".to_string());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert_eq!(
            cb.calls,
            vec!["peek", "snapshot", "wait", "set:привет", "restore"]
        );
        assert_eq!(
            keys.calls,
            vec!["copy".to_string(), "paste".to_string()],
            "Ctrl+C до вставки, после вставки выделение не возвращаем"
        );
    }

    #[test]
    fn multi_word_selection_is_left_alone_after_paste() {
        // Многословное выделение после Ctrl+V остаётся съеденным вставкой: аккорда после вставки нет
        // ни на одном выделении. Следующий хоткей разберётся сам — через фолбэк «последнее слово».
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn yt".to_string());
        let mut keys = Keys::new();
        assert!(matches!(
            recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap(),
            Outcome::Done { .. }
        ));
        assert_eq!(keys.calls, vec!["copy".to_string(), "paste".to_string()]);
    }

    #[test]
    fn html_alongside_text_is_not_a_reason_to_refuse() {
        // Реальный случай из журнала: браузер кладёт HTML Format вместе с текстом. Буфер полный —
        // значит worked, а не отказ.
        let mut cb = Fake::new(Some("что-то до"));
        cb.extra = vec!["HTML Format".into(), "Rich Text Format".into()];
        cb.after_copy = Some("ghbdtn".to_string());
        let mut keys = Keys::new();

        assert!(matches!(
            recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap(),
            Outcome::Done { .. }
        ));
        assert_eq!(cb.text.as_deref(), Some("что-то до"));
    }

    #[test]
    fn empty_clipboard_still_gets_restored() {
        let mut cb = Fake::new(None);
        cb.after_copy = Some("bdfyjd".to_string());
        let mut keys = Keys::new();

        assert!(matches!(
            recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap(),
            Outcome::Done { .. }
        ));
        // Снимок был пустым — значит и после восстановления буфер пуст, а не с нашим текстом.
        assert_eq!(cb.text, None);
        assert!(cb.calls.iter().any(|c| c == "restore"));
    }

    #[test]
    fn no_selection_touches_nothing() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(out, Outcome::NoSelection);
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert!(
            !cb.calls
                .iter()
                .any(|c| c.starts_with("set:") || c == "restore")
        );
    }

    #[test]
    fn whole_line_copy_is_not_a_selection() {
        // Случай Notepad++ из замера 2026-12-05 (`.sandbox/npp/live4.log`): каретка в начале строки,
        // выделения нет, но Ctrl+C кладёт в буфер строку вместе с переводом. Текст изменился, и без
        // метки line-copy конвейер счёл бы это выделением и вставил перекодированную строку рядом —
        // пользователь видел «мама123fffvfvf123ааа».
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn\r\n".to_string());
        cb.whole_line = true;
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(out, Outcome::WholeLine("ghbdtn\r\n".into()));
        // Строку в буфер положил наш же синтетический Ctrl+C (своего `copy` вне конвейера в этом
        // окне нет), поэтому отказ возвращает снимок — пункт 2.1 аудита. Главное здесь другое:
        // перекодированный текст НЕ вставляется, иначе вышла бы та самая удвоенная строка.
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert!(
            !cb.calls.iter().any(|c| c.starts_with("set:")),
            "в буфер мы ничего не писали"
        );
        assert_eq!(keys.calls, vec!["copy".to_string()], "Ctrl+V не отправляем");
    }

    #[test]
    fn incomplete_backup_stops_before_ctrl_c() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.lost = vec!["CF_BITMAP".into()];
        cb.lost_content = vec!["CF_BITMAP".into()];
        cb.after_copy = Some("должно быть недостижимо".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(out, Outcome::NotRestorable(vec!["CF_BITMAP".into()]));
        // Снимок снять успели, а вот нажатия и записи в буфер — нет.
        assert_eq!(cb.calls, vec!["peek", "snapshot"]);
        assert!(keys.calls.is_empty(), "Ctrl+C не отправляем");
    }

    #[test]
    fn lost_service_format_does_not_stop_the_pipeline() {
        // Случай Notepad++: MSDEVLineSelect прочесть нельзя в принципе, но это метка выделения,
        // а не содержимое. Если бы мы вставали по любой потере, перекодировка не работала бы ни в
        // одном редакторе кода.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.lost = vec!["MSDEVLineSelect".into()];
        cb.after_copy = Some("ghbdtn".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "снимок вернули");
    }

    #[test]
    fn image_buffer_kind_is_information_not_a_ban() {
        // Случай из живой проверки 2026-12-05 (`.sandbox/npp/live8.log`): в буфере лежит снимок
        // экрана, и платформенный слой честно сообщает тип «картинка». Битмап-ручку мы не читаем,
        // но пиксели сняты блоками CF_DIB, поэтому `lost_content` пуст — значит перекодировка
        // работает. Решает именно список потерянного СОДЕРЖИМОГО, а не ярлык типа: иначе любой
        // скриншот в буфере глушил бы слушателя.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.kind = BufferKind::Image;
        cb.extra = vec!["CF_BITMAP".into(), "CF_DIB".into()];
        cb.lost = vec!["CF_BITMAP".into()];
        cb.after_copy = Some("ghbdtn".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "снимок вернули");
    }

    #[test]
    fn text_without_table_chars_keeps_the_fresh_copy() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("12345 !?".to_string());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, false, false).unwrap();
        assert_eq!(out, Outcome::NothingToRecode("12345 !?".into()));
        // Пользователь только что скопировал этот текст: не откатываем его обратно в «старый буфер».
        assert_eq!(cb.text.as_deref(), Some("12345 !?"));
    }

    #[test]
    fn missing_selection_selects_the_word_and_recodes() {
        // Главная ветка: выделения нет, `word_fallback` даёт право выделить
        // последнее слово самим — и перекодировка всё равно происходит.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.after_word = Some("ghbdtn".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(
            keys.calls,
            vec![
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "paste".to_string(),
            ],
            "второй Ctrl+C — уже после выделения слова; после вставки аккорда нет"
        );
        // Второй peek — перенумерация базы сравнения между попытками, не лишний снимок.
        assert_eq!(
            cb.calls,
            vec![
                "peek",
                "snapshot",
                "wait",
                "peek",
                "wait",
                "set:привет",
                "restore"
            ]
        );
    }

    #[test]
    fn whole_line_falls_back_to_the_word() {
        // Тот же случай Notepad++, что и в `whole_line_copy_is_not_a_selection`, но с разрешением
        // выделить слово: метка line-copy — ещё не отказ, а сигнал попробовать слово.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("мама мыла ghbdtn\r\n".into());
        cb.whole_line = true;
        cb.after_word = Some("ghbdtn".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            }
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "снимок вернули");
    }

    #[test]
    fn second_attempt_compares_against_the_fresh_copy() {
        // Проверка перенумерации базы: первая попытка положила в буфер строку целиком. Если бы
        // вторая ждала изменения относительно НАЧАЛЬНОГО содержимого, любое состояние выглядело бы
        // «изменилось», и конвейер принял бы ту же строку за выделение — ровно тот дефект
        // «мама123fffvfvf123ааа» из live4.log.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("мама мыла раму\r\n".into());
        cb.whole_line = true;
        cb.after_word = None; // вторая попытка ничего не добавила: каретка в пустой строке
        cb.word_whole_line = true;
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap();
        assert_eq!(out, Outcome::NoSelection);
        // Пункт 2.1 аудита 2026-12-06: строку в буфер положил НАШ Ctrl+C (своего вызова `copy` в
        // этом проходе не было), поэтому отказ возвращает снимок. Ни `set:`, ни `paste` не были.
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        assert_eq!(cb.calls.last().map(String::as_str), Some("restore"));
        assert!(!cb.calls.iter().any(|c| c.starts_with("set:")));
        assert!(
            !keys.calls.iter().any(|c| c == "paste"),
            "Ctrl+V не отправляем"
        );
    }

    #[test]
    fn word_is_selected_once_and_retried_while_the_buffer_is_silent() {
        // Право на расширение расходуется один раз: если тап ничего не добавил, мы повторяем его
        // WORD_RETRY раз и останавливаемся, а не крутим цикл.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.after_word = None;
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap();
        assert_eq!(out, Outcome::NoSelection);
        assert_eq!(
            keys.calls,
            vec![
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string()
            ]
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"));
        // Возврата буфера здесь быть не должно: за весь проход в него не легло ни одного нашего
        // байта, а `restore` открыл бы и перезаписал чужое содержимое.
        assert!(
            !cb.calls.iter().any(|c| c == "restore"),
            "лишний вызов restore: {:?}",
            cb.calls
        );
    }

    #[test]
    fn outcome_reads_as_one_journal_line() {
        assert_eq!(
            Outcome::NoSelection.to_string(),
            "выделения нет: после Ctrl+C буфер не изменился"
        );
        // У строки без выделения — своя формулировка: по ней видно, что сработала именно проверка
        // метки line-copy, а не молчание приложения.
        let line = Outcome::WholeLine("ghbdtn\r\n".into()).to_string();
        assert!(
            line.starts_with("выделения нет: Ctrl+C скопировал строку целиком"),
            "{line}"
        );
        let done = Outcome::Done {
            from: "ghbdtn".into(),
            to: "привет".into(),
        }
        .to_string();
        assert!(
            done.contains("«ghbdtn» → «привет»") && done.contains("буфер возвращён из снимка"),
            "{done}"
        );
        // Длинное выделение в журнал целиком не пишем.
        let long = Outcome::NothingToRecode("x".repeat(60)).to_string();
        assert!(long.contains("… (всего 60)"), "{long}");
    }

    /// Сценарий пользователя: набрано «моя k.,jdm», выделения нет. Каждый тап «выделить слово»
    /// приносит слева ещё кусок, пробел появляется на четвёртом — и перекодируется только
    /// латинский кусок, а «моя» остаётся как было.
    #[test]
    fn smart_mode_expands_until_a_space_and_keeps_the_cyrillic_word() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some("jdm".into()),
            Some(".jdm".into()),
            Some("k.,jdm".into()),
            Some("моя k.,jdm".into()),
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "моя k.,jdm".into(),
                to: "моя любовь".into()
            },
            "{out:?}"
        );
        let words = keys.calls.iter().filter(|c| **c == "word").count();
        assert_eq!(words, 4, "четыре тапа до пробела: {:?}", keys.calls);
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "буфер возвращён");
    }

    /// Пробела в строке нет вовсе — одно слово. Расширение останавливается на том, что буфер
    /// перестал расти, и в перекодировку уходит набранное, а не «выделения нет».
    #[test]
    fn smart_mode_stops_where_the_selection_stops_growing() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        // После второго тапа редактор уже не может расширить выделение: каретка в начале строки.
        cb.words = vec![Some("ghbdtn".into()), None];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn".into(),
                to: "привет".into()
            },
            "{out:?}"
        );
        assert_eq!(
            keys.calls,
            vec![
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "paste".to_string()
            ],
            "буфер молчит два повтора подряд — вставка по тому, что уже выделено"
        );
    }

    /// Галочка выключена — старое поведение: ровно одно выделение слова, никакого расширения.
    #[test]
    fn plain_mode_never_expands_beyond_one_word() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.after_word = None;
        // Очередь заполнена намеренно: в неё не должны заходить дальше первого элемента, и по её
        // остатку это видно.
        cb.words = vec![Some("k.,jdm".into()), Some("моя k.,jdm".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, false).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "k.,jdm".into(),
                to: "любовь".into()
            },
            "{out:?}"
        );
        assert_eq!(
            keys.calls,
            vec![
                "copy".to_string(),
                "word".to_string(),
                "copy".to_string(),
                "paste".to_string()
            ]
        );
        assert_eq!(cb.words.len(), 1, "второй тап не был востребован");
    }

    /// Выделение человека священно: в умном режиме мы его не расширяем, даже там нет пробела.
    #[test]
    fn smart_mode_does_not_touch_the_users_own_selection() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("k.,jdm".into());
        cb.words = vec![Some("моя k.,jdm".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "k.,jdm".into(),
                to: "любовь".into()
            },
            "{out:?}"
        );
        assert!(
            !keys.calls.contains(&"word".to_string()),
            "{:?}",
            keys.calls
        );
    }

    /// Живой случай пользователя: выделил «ффф aaa» и отпустил хоткей при включённой галочке.
    /// Разбор по словам здесь мешает: он пощадил бы кириллическое слово и дал «ффф ффф».
    /// Своё выделение меняется раскладкой ЦЕЛИКОМ — ровно как при выключенной галочке.
    #[test]
    fn smart_mode_swaps_the_users_whole_selection_regardless_of_words() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ффф aaa".into());
        cb.words = vec![Some("моя ффф aaa".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ффф aaa".into(),
                to: "aaa ффф".into()
            },
            "{out:?}"
        );
        assert!(
            !keys.calls.contains(&"word".to_string()),
            "{:?}",
            keys.calls
        );
    }

    /// Оба слова набраны латиницей: `recode_smart` считает текст однородным и совпадает с обычным
    /// `recode`, поэтому без правила «не трогаем первое» слились бы оба слова. Здесь важно, что
    /// слева от пробела остаётся ровно то, что человек набрал сам.
    #[test]
    fn smart_mode_recodes_only_the_last_word_when_both_are_latin() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![Some("kjrfkmyj".into()), Some("ghbdtn kjrfkmyj".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn kjrfkmyj".into(),
                to: "ghbdtn локально".into()
            },
            "{out:?}"
        );
    }

    /// Слово на пустой строке: пробела нет вовсе, тапы упираются в начало строки. В перекодировку
    /// уходит оно целиком — правило «последнее слово» не должно съедать одиночный набор.
    #[test]
    fn smart_mode_recodes_a_single_word_when_the_line_starts_with_it() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some("jdm".into()),
            Some(".jdm".into()),
            Some("k.,jdm".into()),
            None,
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "k.,jdm".into(),
                to: "любовь".into()
            },
            "{out:?}"
        );
    }

    /// Живой случай пользователя: после слова стоит пробел. Первый тап приносит «jdm » — пробел на
    /// конце не граница слова слева, поэтому тапаем дальше, а хвост возвращается байт в байт.
    #[test]
    fn smart_mode_ignores_the_trailing_space_and_gives_it_back() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some("jdm ".into()),
            Some("k.,jdm ".into()),
            Some(" моя k.,jdm ".into()),
            None,
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: " моя k.,jdm ".into(),
                to: " моя любовь ".into()
            },
            "{out:?}"
        );
    }

    /// Первый тап выделил только хвостовой пробел: перекодировать в нём нечего, и молчать нельзя —
    /// расширение продолжается, пока не доберём слово.
    #[test]
    fn smart_mode_expands_past_a_whitespace_only_selection() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some(" ".into()),
            Some("k.,jdm ".into()),
            Some("  k.,jdm ".into()),
            None,
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "  k.,jdm ".into(),
                to: "  любовь ".into()
            },
            "{out:?}"
        );
    }

    /// Хвостовые пробелы: не граница слова и не участник перекодировки, но и не потеря.
    #[test]
    fn trailing_space_is_not_a_word_gap() {
        assert!(!has_word_gap("jdm "));
        assert!(!has_word_gap("   "));
        assert!(has_word_gap("k.,jdm моя"));
        assert_eq!(head_of("моя k.,jdm  "), "моя k.,jdm");
        assert_eq!(head_of("   "), "");
        assert_eq!(head_of(""), "");
    }

    /// Невидимка — не буква и не часть слова. Без её учёта тап через перевод строки в
    /// contenteditable приносил «ыфвф \r\n\u{200b}», «последним словом» оказывался сам
    /// невидимка, и проход отвечал «перекодировать нечего» (претензия 2026-12-08).
    #[test]
    fn zero_width_space_is_a_word_boundary() {
        assert_eq!(head_of("ыфвф \r\n\u{200b}"), "ыфвф");
        assert_eq!(head_of("\r\n\u{200b}"), "");
        assert_eq!(last_token("ыфвф \r\n\u{200b}"), Some((0, 8)));
        assert_eq!(last_token("sada\u{200b}love"), Some((7, 11)));
        assert!(has_word_gap("sada\u{200b}love"));
        assert!(!has_word_gap("sada\u{200b}"));
    }

    /// Тот же случай целиком: каретка на новой строке поля чата, выделения нет. Первый тап
    /// приносит пустую строку с невидимкой — это не граница слова, и расширение продолжается,
    /// пока не доберётся до слова выше. Замер `app/switch.log` 05:02:42–05:03:32: раньше на этом
    /// же месте проход обрывался, и каждый следующий запуск лишь двигал выделение левее.
    #[test]
    fn smart_mode_recodes_through_a_chromium_line_break() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some("\r\n\u{200b}".into()),
            Some("ыфвф \r\n\u{200b}".into()),
            Some("sad ыфвф \r\n\u{200b}".into()),
            None,
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "sad ыфвф \r\n\u{200b}".into(),
                to: "sad sada \r\n\u{200b}".into()
            },
            "{out:?}"
        );
        assert_eq!(
            keys.calls.iter().filter(|c| *c == "word").count(),
            3,
            "{:?}",
            keys.calls
        );
    }

    /// Выделение самого человека — объём работы, который он выбрал сам: здесь перекодировка идёт
    /// по всему выделенному, без «только последнее слово».
    #[test]
    fn smart_mode_recodes_the_whole_user_selection() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn kjrfkmyj".into());
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "ghbdtn kjrfkmyj".into(),
                to: "привет локально".into()
            },
            "{out:?}"
        );
        assert!(
            !keys.calls.contains(&"word".to_string()),
            "{:?}",
            keys.calls
        );
    }

    /// В набранном только пробелы — перекодировать нечего, и вставка не должна случиться.
    #[test]
    fn smart_mode_skips_text_without_a_single_letter() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![Some("   ".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(out, Outcome::NothingToRecode("   ".into()), "{out:?}");
        assert!(
            !keys.calls.contains(&"paste".to_string()),
            "{:?}",
            keys.calls
        );
    }

    /// Границы последнего слова: хвостовые пробелы в слово не входят, ведущие — тоже.
    #[test]
    fn last_token_skips_surrounding_spaces() {
        assert_eq!(last_token("моя k.,jdm"), Some((7, 13)));
        assert_eq!(last_token("k.,jdm "), Some((0, 6)));
        assert_eq!(last_token("  k.,jdm"), Some((2, 8)));
        assert_eq!(last_token("k.,jdm"), Some((0, 6)));
        assert_eq!(last_token("   "), None);
        assert_eq!(last_token("a  "), Some((0, 1)));
        assert_eq!(last_token("a  b"), Some((3, 4)));
        assert_eq!(last_token("моя  любовь"), Some((8, 20)));
    }

    /// Слово стоит ПОСЛЕ перевода строки: чужая строка сверху возвращается байт в байт, поэтому
    /// вставка безопасна и перекодировка обязана случиться.
    #[test]
    fn smart_mode_recodes_a_word_after_a_newline() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![Some("прошлая строка\nk.,jdm".into())];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "прошлая строка\nk.,jdm".into(),
                to: "прошлая строка\nлюбовь".into()
            },
            "{out:?}"
        );
        assert!(
            keys.calls.contains(&"paste".to_string()),
            "{:?}",
            keys.calls
        );
    }

    /// Живой случай пользователя: набрано «привет k.,jdm», ниже два перевода строки и пробелы,
    /// каретка в конце. Хвост из переводов — не повод молчать: тапы добирают слово, переводы
    /// возвращаются как стояли.
    ///
    /// Очередь `words` — замер блокнота 2026-12-07 (`.sandbox/tap-probe-a.ps1`): аккорд
    /// `RCtrl+RShift+←` идёт по словам через знаки препинания, поэтому до пробела слева дело
    /// доходит только на шестом тапе — `MAX_EXPAND` должен это выдерживать.
    #[test]
    fn smart_mode_recodes_through_a_trailing_newline_tail() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![
            Some("\r\n   ".into()),
            Some("\r\n \r\n   ".into()),
            Some("jdm \r\n \r\n   ".into()),
            Some(".,jdm \r\n \r\n   ".into()),
            Some("k.,jdm \r\n \r\n   ".into()),
            Some("привет k.,jdm \r\n \r\n   ".into()),
            None,
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "привет k.,jdm \r\n \r\n   ".into(),
                to: "привет любовь \r\n \r\n   ".into()
            },
            "{out:?}"
        );
        assert_eq!(
            keys.calls.iter().filter(|c| *c == "word").count(),
            6,
            "{:?}",
            keys.calls
        );
    }

    /// Тап мог не дойти до приложения, и тогда Ctrl+C приносит СТАРОЕ выделение: «буфер не
    /// изменился». Это не конец расширения — тап повторяется, и слово всё-таки добирается.
    #[test]
    fn smart_mode_repeats_a_tap_that_the_buffer_did_not_notice() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        // Первый тап потерян, второй принёс слово, третий — границу слева.
        cb.words = vec![
            None,
            Some("k.,jdm \r\n \r\n   ".into()),
            Some("привет k.,jdm \r\n \r\n   ".into()),
        ];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "привет k.,jdm \r\n \r\n   ".into(),
                to: "привет любовь \r\n \r\n   ".into()
            },
            "{out:?}"
        );
        assert_eq!(
            keys.calls.iter().filter(|c| *c == "word").count(),
            3,
            "тап, фолбэк, повтор потерянного: {:?}",
            keys.calls
        );
    }

    /// Бюджет повторов конечен: если буфер молчит `WORD_RETRY + 1` раз подряд, проход заканчивается
    /// честно — «выделения нет», а не бесконечным стрелянием Ctrl+C в приложение.
    #[test]
    fn smart_mode_stops_after_the_retry_budget() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = None;
        cb.words = vec![None, None, None];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(out, Outcome::NoSelection);
        assert_eq!(
            keys.calls.iter().filter(|c| *c == "word").count(),
            3,
            "{:?}",
            keys.calls
        );
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "буфер не тронут");
    }

    #[test]
    fn a_failure_after_our_copy_returns_the_snapshot() {
        // Пункт 5 аудита 2026-12-06: отказ `wait_change` — живой случай (спор за буфер), и к нему
        // приложение уже успело положить наше выделение. Без возврата снимка человек нашёл бы в
        // буфере нашу копию вместо того, что копировал сам.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn".to_string());
        cb.fail = Some("wait");
        let mut keys = Keys::new();
        let err = match recode_selection(&mut cb, &mut keys, SETTLE, false, false) {
            Ok(out) => panic!("отказ чтения обязан вернуться ошибкой: {out}"),
            Err(err) => err,
        };
        assert!(format!("{err}").contains("спор за буфер"), "{err}");
        assert_eq!(
            cb.text.as_deref(),
            Some("старый буфер"),
            "нашу копию вернули снимком: {:?}",
            cb.calls
        );
        assert!(
            cb.calls.iter().any(|c| c == "restore"),
            "возврат обязан случиться: {:?}",
            cb.calls
        );
    }

    #[test]
    fn a_failure_before_the_copy_leaves_the_buffer_alone() {
        // Обратная сторона того же правила: если Ctrl+C не нажимался, в буфере не наше содержимое,
        // и `restore` затёр бы то, что человек успел скопировать после нашего отказа.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.fail = Some("peek");
        let mut keys = Keys::new();
        let err = match recode_selection(&mut cb, &mut keys, SETTLE, false, false) {
            Ok(out) => panic!("отказ чтения буфера обязан вернуться ошибкой: {out}"),
            Err(err) => err,
        };
        assert!(format!("{err}").contains("буфер занят"), "{err}");
        assert_eq!(cb.calls, vec!["peek".to_string()], "{:?}", cb.calls);
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "буфер не тронут");
    }

    #[test]
    fn a_refused_write_leaves_the_buffer_as_it_was() {
        // Отказ `set_text`: перекодированный текст в буфер не лёг, но нашу же копию вернуть обязаны.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn".to_string());
        cb.fail = Some("set");
        let mut keys = Keys::new();
        let err = match recode_selection(&mut cb, &mut keys, SETTLE, false, false) {
            Ok(out) => panic!("отказ записи обязан вернуться ошибкой: {out}"),
            Err(err) => err,
        };
        assert!(format!("{err}").contains("не дали занять буфер"), "{err}");
        assert_eq!(cb.text.as_deref(), Some("старый буфер"), "{:?}", cb.calls);
        assert_eq!(
            keys.calls,
            vec!["copy".to_string()],
            "вставка не ставится, если текст в буфер не лёг"
        );
    }

    #[test]
    fn a_failed_snapshot_return_says_so_in_the_error() {
        // Если не вернулся и снимок, вторая ошибка обязана быть видна: иначе журнал утверждал бы,
        // что буфер в порядке, хотя в нём осталась наша вставка.
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("ghbdtn".to_string());
        cb.fail = Some("restore");
        let mut keys = Keys::new();
        let err = match recode_selection(&mut cb, &mut keys, SETTLE, false, false) {
            Ok(out) => panic!("отказ возврата обязан вернуться ошибкой: {out}"),
            Err(err) => err,
        };
        let text = err.to_string();
        assert!(text.contains("спор за буфер"), "{text}");
        assert!(text.contains("снимок не вернулся"), "{text}");
        assert_eq!(
            cb.text.as_deref(),
            Some("привет"),
            "вот что остаётся в буфере, если возврат не удался"
        );
        assert_eq!(
            cb.calls.iter().filter(|c| *c == "restore").count(),
            2,
            "страховка пробует ещё раз: {:?}",
            cb.calls
        );
    }

    #[test]
    fn not_restorable_prints_the_lost_formats() {
        // Пункт 5 аудита 2026-12-06: этот исход — единственная строка, которую человек видит при
        // картинке или файлах в буфере, поэтому имена форматов обязаны в неё попадать.
        let text = Outcome::NotRestorable(vec!["CF_BITMAP".into(), "FileGroupDescriptor".into()])
            .to_string();
        assert!(text.contains("CF_BITMAP"), "{text}");
        assert!(text.contains("FileGroupDescriptor"), "{text}");
        assert!(text.contains("не трогали ничего"), "{text}");
    }

    /// Сценарий пользователя: три «Ctrl+Shift+Left» без пауз, затем Ctrl+C, затем хоткей. Выделение
    /// сделал человек, поэтому своих тапов нет (см. `smart_mode_swaps_the_users_whole_selection…`), а
    /// переписывается ВСЁ выделение: здесь это и нужно — все три слова набраны не в той раскладке.
    #[test]
    fn three_hand_taps_over_three_latin_words_swap_all_three() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("zkbdun kjmu kf,jnf".into());
        cb.words = vec![];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "zkbdun kjmu kf,jnf".into(),
                to: "яливгт лоьг лабота".into()
            },
            "{out:?}"
        );
        assert!(
            !keys.calls.contains(&"word".to_string()),
            "на выделении человека тапов нет: {:?}",
            keys.calls
        );
    }

    /// Когда трёх тапов мало: идентификатор из пяти шагов (редакторы кода ломают его по `_`) или
    /// URL с точками и слешами. Треть тапов покрывает кусок, остальное остаётся латиницей — и
    /// следующий запуск берёт уже другой кусок. Разделители `_` перекодировка сохраняет, буквы
    /// меняются все, поэтому осколки читаемы, но не исправлены.
    #[test]
    fn an_identifier_longer_than_three_tokens_is_only_partly_covered() {
        let mut cb = Fake::new(Some("старый буфер"));
        // Ровно то, что даёт выделение трёх последних шагов `get_http_response_body_json`.
        cb.after_copy = Some("body_json".into());
        cb.words = vec![];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "body_json".into(),
                to: "ищвн_оыщт".into()
            },
            "{out:?}"
        );
        // Хвост идентификатора целиком: тот же текст без соседних шагов меняется так же.
        assert_eq!(
            super::recode("get_http_response_body_json"),
            "пуе_реез_куызщтыу_ищвн_оыщт"
        );
    }

    /// Опасный случай «трёх тапов»: третий шаг захватывает точку конца предложения, а в русской
    /// раскладке на месте точки лежит «ю». Так ведёт себя `recode` — он меняет и пунктуацию, потому
    /// что внутри латинского слова «k.,jdm» точка и запятая действительно буквы. Замер этого хода:
    /// «zkbdun kjmu ghjnbnm.» → «яливгт лоьг протитью». Тест фиксирует текущее поведение, а не
    /// правильное: решение по знакам препинания на краю выделения принимает человек.
    #[test]
    fn a_sentence_period_inside_the_selection_becomes_a_cyrillic_letter() {
        let mut cb = Fake::new(Some("старый буфер"));
        cb.after_copy = Some("zkbdun kjmu ghjnbnm.".into());
        cb.words = vec![];
        let mut keys = Keys::new();

        let out = recode_selection(&mut cb, &mut keys, SETTLE, true, true).unwrap();
        assert_eq!(
            out,
            Outcome::Done {
                from: "zkbdun kjmu ghjnbnm.".into(),
                to: "яливгт лоьг протитью".into()
            },
            "{out:?}"
        );
        // Число с узким пробелом и десятичной точкой: пробел устоял, точка стала «ю».
        assert_eq!(super::recode("1\u{202f}234.56"), "1\u{202f}234ю56");
    }
}
