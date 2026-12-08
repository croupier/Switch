// Ресурсы Windows (иконка продукта + блок версии) для `switch.exe`.
// Текст генератора — в `assets/version-info-build.rs`, он же подключается из `crates/stub`.
#[cfg(windows)]
include!("../../assets/version-info-build.rs");

fn main() {
    #[cfg(windows)]
    embed("switch", "qexSwitcher — слушатель горячих клавиш");

    // Номер билда в подсказке трея и в журнале — служебное средство живых проверок: по нему видно,
    // какая именно сборка сейчас висит в лотке. В релизе его быть не должно, там сборку зовут
    // `set QEX_BADGE=0 cargo build --release` — и подсказка, и лог остаются без номера. Бейджа на
    // самой иконке с 2026-12-07 нет, но имя переключателя оставлено: оно уже вписано в команды
    // сборки.
    println!("cargo:rustc-env=QEX_BUILD={}", build_number());
    // Номер считается по `.git`, а cargo про него не спрашивает сам: без этих строк значение
    // осталось бы от прошлой сборки, и подсказка показала бы старый коммит. То же касается
    // переключателя: без строки ниже релизная сборка с `QEX_BADGE=0` молча взяла бы из кеша уже
    // собранный exe с номером.
    println!("cargo:rerun-if-env-changed=QEX_BADGE");
    println!("cargo:rerun-if-changed=../../.git/index");
    println!("cargo:rerun-if-changed=../../.git/refs");
    println!("cargo:rerun-if-changed=../../.git/packed-refs");
}

/// Порядковый номер коммита HEAD, а `+` — если в рабочем дереве есть незакоммиченное.
///
/// `0` означает «номера не будет»: так происходит при `QEX_BADGE=0` (релиз) и когда `git` не
/// запустился — например в сборке из архива исходников без каталога `.git`.
fn build_number() -> String {
    if std::env::var("QEX_BADGE").is_ok_and(|v| v == "0") {
        return "0".to_string();
    }
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_default();
    let count = match git(&dir, &["rev-list", "--count", "HEAD"])
        .trim()
        .parse::<u32>()
    {
        Ok(n) => n,
        Err(_) => return "0".to_string(),
    };
    if git(&dir, &["status", "--porcelain"]).trim().is_empty() {
        count.to_string()
    } else {
        format!("{count}+")
    }
}

fn git(dir: &str, args: &[&str]) -> String {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).to_string())
        .unwrap_or_default()
}
