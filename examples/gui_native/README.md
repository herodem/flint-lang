# GUI s nativním vzhledem (zkouška)

Okno, text, textové pole, zaškrtávátko a tlačítka kreslí sám systém. Pod tím je
knihovna v C [libui-ng](https://github.com/libui-ng/libui-ng) (licence MIT, sama se
označuje za „mid-alpha“).

## Spuštění na Windows

- Hned: `native-gui.exe` (vedle něj musí ležet `ui.dll`).
- Ze zdrojáků: v této složce `flint run`. Potřebuje překladač s closures.
- Hotový program se rozdává jako `.exe` + `ui.dll`.

`flint build` díky `[windows] console = false` ve `flint.toml` sestaví program bez okna konzole.
Výpisy a hlášky při pádu pak nejsou vidět; při ladění použij `flint run`, tam vidět jsou.

## Linux

`LD_LIBRARY_PATH=libui/linux-x64 flint run` (potřebuje GTK 3). macOS: libui-ng ho umí,
ale knihovna pro něj tu není sestavená a nic se tam nezkoušelo.

## Soubory

| Soubor | Co to je |
|---|---|
| `ui.fl` | knihovna, obyčejný modul ve Flintu nad `extern "C"`; překladač o ní nic neví |
| `main.fl` | ukázkový program |
| `ui.dll`, `libui/windows-x64/ui.lib` | libui-ng pro Windows (commit 43ba1ef) a soubor pro linker |
| `libui/linux-x64/libui.so` | libui-ng pro Linux |
| `libui/flint-windows.patch` | dvě úpravy libui-ng pro Windows: moderní vzhled bez manifestu v programu a ostré písmo při zvětšení nad 100 % |

`ui.dll` je sestavená pomocí MinGW (`meson --default-library=static`, pak jedna DLL i se zdrojem
`windows/resources.rc`), `ui.lib` pomocí `llvm-dlltool`.

## Jak se to používá

```
mut app := own App::new().unwrap();
name := TextField::new();
hello := Button::new("Pozdravit");
app.onClick(hello, move void fn() => { println("Ahoj, {0}", name.text()); });
```

- Widget je jen malá hodnota, která se kopíruje jako číslo; closure si ji vezme přes `move`.
  Skutečné widgety patří `App` a končí s ní. Použití po jejím konci je panic.
- Closures se dávají přes `app`, ne `hello.onClick(...)`: `App` si pamatuje, co si closure půjčila,
  a překladač to hlídá (např. „`a` borrows `s`, which no longer exists“).
- Dokud closure běží, nespustí se podruhé (např. když sama ukazuje `window.message(...)`).
- Všechno se musí volat z vlákna, které vytvořilo `App`. Překladač to zatím nehlídá (chybí `Send`).

## Co ve Flintu chybělo

Jazyk se kvůli tomu neměnil. Obešlo se to takto:

1. **Generická funkce nejde uložit jako hodnota** (`free = cleanup<F>`; v Rustu ano). Obchází se lambdou uvnitř generické funkce.
2. **`extern "C"` funkce nemůže být generická** (v Rustu ano). Proto je mezi C a closure o jeden krok víc.
3. **Není `F : 'static` ani `F : 'a`.** Knihovna místo toho má v `App` prázdné pole `'a string borrows`
   (jako `PhantomData` v Rustu).
4. **Closures různých typů nejdou do jednoho seznamu** (`dyn`). `ui.fl` si to dělá ručně v `unsafe`.
   S `dyn` by šlo `List<Box<dyn FnMut>>`.
5. **`flint.toml` neumí ke spuštěnému programu přikopírovat DLL.**
