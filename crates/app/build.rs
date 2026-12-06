// Ресурсы Windows (иконка продукта + блок версии) для `switch.exe`.
// Текст генератора — в `assets/version-info-build.rs`, он же подключается из `crates/stub`.
#[cfg(windows)]
include!("../../assets/version-info-build.rs");

fn main() {
    #[cfg(windows)]
    embed("switch", "qexSwitcher — слушатель горячих клавиш");
}
