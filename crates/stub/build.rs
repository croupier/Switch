// Ресурсы Windows (иконка продукта + блок версии) для `stub.exe`.
// Текст генератора — в `assets/version-info-build.rs`, он же подключается из `crates/app`.
#[cfg(windows)]
include!("../../assets/version-info-build.rs");

fn main() {
    #[cfg(windows)]
    embed("stub", "qexSwitcher — заглушка действия по хоткею");
}
