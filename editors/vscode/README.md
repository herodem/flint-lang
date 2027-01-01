# Flint pro VS Code

Rozšíření pro jazyk Flint (soubory `.fl`):

- **zvýraznění syntaxe** (klíčová slova `use`, `pub`, `as`, `mut`, `const`, `static`, `unsafe`, `trait`, `where`, `req`/`ens`, vestavěné traity `Comparable`/`Equatable`/`Printable`/`Copy`/`Deref`/`DerefMut`, adresa `&x`, cykly `for`/`while`/`do`, `break`/`continue`, `own`, `copy`, `fn`, `struct`, `enum`, `impl`, `type`, `match`, `try`, `Result`, `Ok`/`Err`, prvky n-tic `t.0`, typy, čísla, řetězce, komentáře, operátory; zastaralé `ref`, `->`, `@` jsou zvýrazněné jako chyba),
- **kontrola chyb** – při psaní a ukládání spouští `flint check --json` a chyby ukazuje přímo v kódu a v panelu Problems (včetně nápovědy `help:` a odkazů na související místa),
- **Go to Definition** (`F12`, `Ctrl+klik`, `Alt+F12` náhled) – skok na deklaraci funkce, metody (`x.m()`, `Typ::f()`), struktury, enumu, traitu, aliasu typu, pole, varianty enumu, lokální proměnné a parametru, globální proměnné, typového parametru `<T>`; na `use` skočí do souboru modulu (nebo na jmenovanou položku), funguje i do `std/` a do vygenerovaných `build/c/*.fl` z `use c "x.h"`,
- **doplňování kódu** (při psaní, po `.` a `::`, nebo `Ctrl+mezerník`) – pole a metody hodnoty, obsah modulů a typů, varianty enumu, zbývající pole struktury a větve `match`, proměnné a klíčová slova; nabízí i veřejná jména ze `std` a z ostatních souborů projektu, která v souboru ještě nejsou, a při výběru k nim rovnou dopíše `use`; odpovídá sám překladač (`flint complete`), takže funguje i v rozepsaném souboru s chybami (vypnutelné `flint.completion.enabled`),
- **hover** – po najetí myší ukáže deklaraci (u proměnných její typ) a komentáře `//` nad ní (vypnutelné `flint.hover.enabled`),
- **Find All References** (`Shift+F12`, `Shift+Alt+F12`) – všechna použití jména v celém programu,
- **přejmenování** (`F2`) – proměnné, funkce, typu, pole, metody, varianty… v celém projektu včetně `tests/`, `use` a všech `impl` traitu; překladač změněný program nejdřív zkontroluje, takže obsazené jméno ohlásí a nic nezmění. Místa, u kterých si není jistý (kód v `quote { }`), ukáže VS Code v náhledu k potvrzení,
- **formátování** (`Shift+Alt+F`, Format Document) – srovná mezery, odsazení a zalomení řádků přes `flint fmt`; soubor s chybou syntaxe nechá být. Při každém uložení to dělá, když si v nastavení VS Code zapnete `"[flint]": { "editor.formatOnSave": true }`,
- automatické párování závorek a uvozovek, komentování řádků `Ctrl+/` a blokový komentář `/* */` přes `Shift+Alt+A` (C# klávesy),
- snippety: `main`, `maini` (`i32 fn main()` s návratovým kódem), `fn`, `struct`, `copystruct`, `union`, `impl`, `if`, `ifelse`, `while`, `for` (počítání nahoru), `forr` (dolů), `dowhile`, `match` (ošetření `Result`), `parse` (`i32::parse(...).or(0)`), `fnresult` (funkce vracející `Result`), `fntuple` (funkce vracející n-tici), `enum`, `enumv` (enum s čísly, typem a výchozí hodnotou), `enumd` (enum s daty), `matche` (`match` na enum), `const`, `static`, `global` (`static mut` globální proměnná), `constfn` (`const fn`), `later` (proměnná s hodnotou nastavenou později), `unsafe` (blok), `ptr` / `ptrmut` (ukazatel pro čtení `*const` / pro zápis `*mut`), `ptrwalk` (procházení bufferu), `ptrptr` (ukazatel na ukazatel), `ptrout` (parametr s `mut` vpředu, který přesměruje ukazatel volajícího), `ptrarr` (pole ukazatelů), `reg` (registr na pevné adrese), `trait`, `impltrait` (`impl Trait for Typ`), `fng` (generická funkce s `where`), `fnreq` (funkce s kontraktem `req`), `structg` (generická struktura s metodami), `printable` (`impl Printable` s metodou `write`), `printf` (`print` s formátem), `fnoption` (funkce vracející `Option`), `matcho` (`match` na `Option`), `enumg` (generický enum), `implenum` (metody enumu), `traitd` (trait s výchozí metodou), `use` / `useitems` / `useas` (načtení modulu), `pubfn` (veřejná funkce), `pubstruct` (veřejná struktura s konstruktorem), `externc` / `externcstruct` (funkce a struktura knihovny v C), `atomic` / `mutex` / `oncelock` / `lazylock` (sdílená hodnota ve `static`, `std::sync`), `lock` (zamčení `Mutex`), `implderef` (`impl Deref` + `DerefMut` pro automatickou dereferenci), `implindex` (indexer `impl Index<K>` + `IndexMut<K>`),
- příkaz **Flint: Run File** (tlačítko ▶ vpravo nahoře) spustí `flint run` v terminálu (přeloží nativní program přes clang a spustí ho); **Flint: Run File in the Interpreter** spustí `flint run --interp`. Nastavení `flint.run.interpreter` (vždy interpret) a `flint.run.release` (optimalizovaný překlad).

## Instalace (bez zveřejňování)

1. Sestavte kompilátor: v kořeni projektu `cargo build --release`.
2. Ve VS Code: `Ctrl+Shift+P` → **Extensions: Install from VSIX…** → vyberte `editors/vscode/flint-lang-0.44.0.vsix`.
   (Nebo z příkazové řádky: `code --install-extension editors\vscode\flint-lang-0.44.0.vsix`.)
3. Otevřete složku projektu a libovolný `.fl` soubor.

Kompilátor se hledá takto: nastavení `flint.path` → `target/release/flint(.exe)` a `target/debug/flint(.exe)` v otevřené složce → `flint` na PATH.

## Nastavení

| Nastavení | Výchozí | Popis |
|---|---|---|
| `flint.path` | prázdné | Cesta ke kompilátoru, např. `C:\Data\My\Projects\flint-lang\target\release\flint.exe` |
| `flint.check.enabled` | `true` | Zapne/vypne kontrolu chyb |
| `flint.check.onType` | `true` | Kontrolovat už při psaní (jinak jen při otevření a uložení) |
| `flint.check.delay` | `400` | Prodleva v ms po posledním stisku klávesy |
| `flint.completion.enabled` | `true` | Nabízet jména při psaní |
| `flint.hover.enabled` | `true` | Ukazovat deklaraci a typ po najetí myší |

## Nová verze rozšíření

Po úpravě souborů v této složce:

```
cd editors/vscode
npx @vscode/vsce package --allow-missing-repository --skip-license
```

a znovu nainstalujte vzniklý `.vsix`.

## Rozhraní `flint check --json`

`flint check --json <soubor>` (nebo `-` pro čtení ze stdin; s `--path <soubor>` kompilátor ví, kde soubor leží, a najde moduly z jeho `use`) vypíše na stdout pole chyb:

```json
[{"severity":"error","message":"…","label":"…","help":"…",
  "range":{"start":{"line":18,"col":10},"end":{"line":18,"col":11}},
  "notes":[{"range":{…},"message":"given away here"}]}]
```

Chyba v jiném souboru projektu se ukáže u `use`, které k němu vede. Řádky i sloupce jsou od 0, sloupce v jednotkách UTF-16 (jako ve VS Code). Bez chyb vypíše `[]` a skončí kódem 0.

## Rozhraní `flint def` a `flint refs`

`flint def --path <soubor> --line L --col C -` (text souboru na stdin, řádek a sloupec od 0, sloupec v UTF-16) vypíše, kde je deklarované jméno na dané pozici:

```json
{"location":{"file":"C:\\…\\shapes.fl","range":{"start":{"line":12,"col":22},"end":{"line":12,"col":25}}},
 "hover":"```flint\nown Circle fn new(Vec2 middle, f64 radius)\n```\n\nkomentář nad deklarací"}
```

nebo `null`. `flint refs` se stejnými parametry vypíše pole `[{"file":…,"range":…}, …]` se všemi použitími (včetně deklarace).
Kompilátor si zapamatuje, co při kontrole programu našel (proměnné, typy, metody podle typu hodnoty), takže to funguje i v souboru s chybami typů. Když soubor nejde ani rozebrat (chyba syntaxe), hledá se deklarace podle textu (`fn jméno`, `struct Jméno`, `jméno :=` …).

## Rozhraní `flint rename`

`flint rename` se stejnými parametry jako `flint def` vypíše jméno na dané pozici, nebo proč ho přejmenovat nejde. S `--to nové` vypíše změny:

```json
{"range":{…},"name":"area"}
{"edits":[{"file":"C:\\…\\shapes.fl","range":{…},"text":"surface","sure":true}, …]}
{"error":"`b` cannot be renamed to `c`: variable `c` is already declared (main.fl:5)"}
```

`sure: false` je místo, u kterého překladač neví, co jméno znamená. Jiné neuložené soubory se předají jako `--unsaved DÉLKA:cesta` (délka v bajtech); jejich texty jsou na stdin před textem souboru.

## Rozhraní `flint complete`

`flint complete` se stejnými parametry jako `flint def` vypíše jména, která se dají na pozici kurzoru napsat:

```json
[{"name":"heal","kind":"method","group":1,"detail":"void fn heal(mut this, i32 by)","doc":"komentář nad deklarací","insert":"heal($0)"}, …]
```

`group` určuje pořadí (menší je výš), `insert` je text k vložení ve tvaru snippetu VS Code (když chybí, vloží se `name`). Jméno, které v souboru ještě není, má navíc `"use":{"path":"std::heap::HashMap","range":…,"text":", HashMap"}`: cestu a změnu textu, která `use` napíše (nový řádek, nebo další jméno do `use std::heap::{…}`). V textech, komentářích a tam, kde se píše nové jméno, vypíše `[]`.
Odpověď počítá stejný lexer, parser a kontrola typů jako u `flint check`: rozepsaný příkaz u kurzoru se jen uzavře, chybné příkazy a deklarace se vynechají a kontroluje se jen funkce, ve které je kurzor.
