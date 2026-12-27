# Samo malované GUI ve Flintu (zkouška)

Okno, text, tlačítko, textové pole a zaškrtávátko. Prvky kreslí a ovládá knihovna
napsaná ve Flintu (`gui.fl`); SDL3 dává jen okno, myš, klávesnici a barevné
obdélníky, SDL3_ttf písmena.

## Spuštění ve Windows

- Hned: dvojklik na `gui-demo.exe` (obě `.dll` musí ležet vedle něj).
- Ze zdrojáků: v této složce `flint run`. Potřebuje Flint s closures.
- `flint build` sestaví program bez okna konzole (`[windows] console = false` ve `flint.toml`); `flint run` výpisy ukazuje.

Linux a macOS: nainstalovat SDL3 a SDL3_ttf, pak `flint run`.

## Soubory

| | |
|---|---|
| `main.fl` | ukázka |
| `gui.fl` | knihovna: `Ui` a její prvky |
| `sdl.fl` | deklarace funkcí z SDL3, které `gui.fl` volá |
| `lib/`, `*.dll` | SDL 3.4.14 a SDL_ttf 3.2.2 pro 64bitové Windows, z oficiálních vydání (`licenses/`) |

## Co umí `Ui`

`label`, `button`, `checkbox`, `textInput`, `enterPressed`, `fieldWidth`, `space`,
`row` (prvky vedle sebe), `setTheme`, `close`.

Textové pole: výběr myší i Shiftem, dvojklik vybere slovo, trojklik vše,
Ctrl+A/C/X/V, Ctrl+šipky, dlouhý text se posouvá. Tab přechází mezi prvky,
mezerník a Enter mačkají tlačítko. Barvy se řídí světlým nebo tmavým režimem
systému a velikost měřítkem displeje.

## Co zatím neumí

- Rolování, víceřádkový text, seznamy, nabídky, obrázky.
- Při tažení okraje okna se obsah ve Windows překreslí až po puštění myši.
- Čtečky obrazovky prvky nevidí (u nativního vzhledu to dává systém).

## Co při psaní chybělo v jazyku

Jazyk ani překladač se kvůli GUI neměnily. Všude šlo problém obejít.

1. `s[1..2]` na proměnné typu `String` je chyba („only arrays can be sliced“), `s[1]` funguje. Rust dovolí obojí. Obchází se `s.asStr()[1..2]`.
2. `*const u8 p = &text.bytes()[0];` je chyba, Rust to dovolí. Obchází se pomocnou proměnnou.
3. `unwrap()` na `Err` neukáže, co v chybě bylo; Rust ji vypíše.
4. `use c "SDL3_ttf/SDL_ttf.h"` funguje, ale kontrola pak trvá asi 5 s místo 1 s a vynechá konstanty zapsané přetypováním (`SDL_WINDOW_RESIZABLE`). Proto má ukázka vlastní `sdl.fl`.
