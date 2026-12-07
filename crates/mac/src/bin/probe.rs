//! Диагностика macOS-слоя без конфига, трея и окна настроек.
//!
//! Нужен потому, что живая проверка перехвата на мини делается по SSH: правого Ctrl там не нажмёшь,
//! а «работает или нет» надо видеть числами. Программа печатает право «Расширенные возможности»,
//! затем сырые события тапа (код, клавиша, направление, синтетика) и сколько секунд они шли.
//!
//! Запуск: `switch-mac-probe [секунд]`, по умолчанию 10. Останов — по истечении времени либо по
//! `Control::Stop` от самого тапа.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use switch_core::hotkey::{KeyId, PhysicalKey, Side};
use switch_core::input::{Control, EventHandler, KeyEvent};
use switch_mac::{inject, keycode, permissions, tap};

fn main() {
    let seconds = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse::<u64>().ok())
        .unwrap_or(10);

    println!("право «Расширенные возможности»: {}", permissions::trusted());
    if !permissions::trusted() {
        println!(
            "запрашиваю право — добавьте программу в Настройки → Конфиденциальность и защита → \
             Расширенные возможности и запустите снова"
        );
        permissions::request();
        return;
    }

    // Считаем события, а не только печатаем: по числу видно, дожил ли тап до конца отведённого
    // времени (система умеет снимать его молча).
    let counter = Arc::new(Mutex::new(0u64));
    let printed = Arc::clone(&counter);
    let handler: EventHandler = Arc::new(Mutex::new(move |ev: KeyEvent| -> Control {
        let mut guard = printed.lock().expect("счётчик отравлен");
        *guard += 1;
        println!(
            "{} ms  {:>7}  {}  код {}  {}",
            ev.at_ms,
            if ev.down { "down" } else { "up" },
            ev.key.display(),
            keycode::encode(ev.key).map_or_else(|| "?".to_string(), |code| code.to_string()),
            if ev.injected { "синтетика" } else { "" },
        );
        Control::Pass
    }));

    let stopper = {
        let counter = Arc::clone(&counter);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(seconds * 500));
            // Впрыск собственной клавиши: тап обязан пометить её как синтетику (метка в
            // пользовательском поле события). Без этой проверки перекодировка выглядела бы живой, а
            // на деле реагировала бы на собственные Ctrl+C и зациклилась.
            let shift = [PhysicalKey::new(KeyId::Shift, Side::Left)];
            let injected = inject::send_keys(&shift, true).and_then(|_| inject::send_keys(&shift, false));
            match injected {
                Ok(()) => println!("впрыснул LShift — жду его в логе с пометкой «синтетика»"),
                Err(err) => println!("впрыск не удался: {err}"),
            }
            std::thread::sleep(Duration::from_millis(seconds * 500));
            println!("проба окончена: {} событий за {seconds} с", count(&counter));
            tap::quit();
        })
    };

    if let Err(err) = tap::listen(handler) {
        println!("тап не работает: {err}");
        return;
    }
    stopper.join().expect("нить остановки не вернулась");
    println!("всего событий: {}", count(&counter));
}

fn count(counter: &Arc<Mutex<u64>>) -> u64 {
    *counter.lock().expect("счётчик отравлен")
}
