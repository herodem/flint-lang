# Flint – Specifikace jazyka

**Verze:** 0.2 (popisuje současnou implementaci)
**Anglická verze:** [SPEC.md](SPEC.md)

Body označené **[OTEVŘENÉ]** zatím nejsou rozhodnuté. Kapitola 20 obsahuje, co je naplánované, ale ještě neimplementované.

---

## 1. Cíle

Flint je univerzální staticky typovaný programovací jazyk, který kombinuje:

- **Bezpečnost paměti bez garbage collectoru** – vlastnictví, přesuny a výpůjčky se kontrolují při kompilaci. Žádný garbage collector, žádný null. Hodí se pro skriptování GUI aplikací i pro operační systémy a embedded zařízení.
- **Kód, který se čte jako C#, Java nebo Python** – typ před jménem, bloky `{ }`, `;` za příkazy, hodnoty se používají přímo (`&` a `*` jen pro uložené výpůjčky, §7.5, a pro ukazatele v nízkoúrovňovém kódu, kapitola 15).
- **Pravidla paměti jsou neviditelná, dokud se neporuší** – čtení hodnoty se nikdy neoznačuje. Píšou se jen dvě věci, na kterých záleží, a to v definici i při volání: `mut` (volaný mění moji hodnotu) a `own` (svoji hodnotu předávám). Porušené pravidlo dá chybovou hlášku, která řekne, jak ho opravit.
- **Jednoduchost na prvním místě** – lifetimy se odvozují a píšou se jen tam, kde by to nebylo jednoznačné.

---

## 2. Programy a zdrojové soubory

- Kódování UTF-8, přípona souborů `.fl`.
- Program může mít víc souborů (moduly, kapitola 17); hlavní soubor obsahuje `main`.
- Soubor se skládá z deklarací `use` a deklarací na nejvyšší úrovni v libovolném pořadí: funkce, struktury, výčty, bloky `impl`, aliasy typů a globální proměnné (kapitola 5.3). Deklaraci lze použít dřív, než je v souboru uvedená.
- Vstupní bod je `main`, bez parametrů. Vrací `void`, `i32` nebo, jako v Rustu, jakýkoli typ s traitem `Termination`, hlavně `Result`. Argumenty programu dává `std::env::args()`.
- Návratový kód programu: `void fn main()` skončí s **0**; `i32 fn main()` vrací návratový kód sám (0 = úspěch, jako `static int Main()` v C#). Do operačního systému se dostane jen dolních 8 bitů (0–255), proto drž hodnotu v tomto rozsahu. Chyba při kompilaci nebo za běhu vždy skončí s **1**.
- **`main` s výsledkem `Result`** smí používat `try` přímo. `Ok()` skončí s **0** (`Ok(n)` u `Result<i32, E>` s `n`); `Err(e)` vypíše na chybový výstup `Error: ` a text `e` a skončí s **1**. Chyba potřebuje `Printable`.
- **`Termination`** (`std::core`) dělá z výsledku `main` návratový kód: `trait Termination { i32 fn report(own this); }`. `void`, `i32` a `Result<T, E>` (`T` s `Termination`, `E` s `Printable`) ho mají ze standardní knihovny, napsaný obyčejným Flintem; vlastní typ ho dostane přes `impl`. Rozdíly od Rustu: chyba se vypisuje přes `Printable` (Rust používá `Debug`) a `i32` jde vrátit přímo.

```
void fn main() {
    println("Ahoj, Flinte!");
}

i32 fn main() {          // varianta: návratová hodnota je návratový kód
    println("Ahoj, Flinte!");
    return 0;
}

own Result<void, Error> fn main() {    // varianta: `try` přímo v `main` (Error ze std::io)
    text := try fs::readToString("map.txt");
    println("{0}", text);
    return Ok();
}

enum Status { Good, Bad }
impl Termination for Status {
    i32 fn report(own this) { match (this) { Good => { return 0; } Bad => { return 3; } } }
}
Status fn main() { return Status::Bad; }    // varianta: vlastní typ, návratový kód 3
```

---

## 3. Lexikální struktura

### 3.1 Komentáře

```
// řádkový komentář: až do konce řádku

/* blokový komentář:
   může mít více řádků */

x := 6 /* i uvnitř výrazu */ / 3;
```

Blokové komentáře fungují jako v C#:

- **Nelze je vnořovat**: komentář končí prvním `*/`. V `/* a /* b */ c */` komentář končí za `b` a poslední `*/` je chyba.
- Neuzavřené `/*` je chyba, která ukazuje na místo, kde komentář začíná.
- `*/` mimo komentář je chyba (`*/` bez odpovídajícího `/*`).
- V řetězci (`"/* text */"`) a v komentáři `//` nemá `/*` žádný význam.

### 3.2 Identifikátory

Písmena, číslice a `_`, nesmí začínat číslicí. **Velká a malá písmena se rozlišují** (`count`, `Count` a `COUNT` jsou tři různá jména).

Jména vestavěných typů (`i32`, `f64`, `bool`, `string`, ...) jsou rezervovaná: nesmí se jmenovat proměnná, parametr, funkce, struktura ani alias. Proto je `(f32)x` vždy přetypování (§12.1). Jménem struktury, enumu, traitu, aliasu typu ani typového parametru v dosahu se také nesmí jmenovat proměnná, parametr, globální proměnná ani funkce. Proto je i `(Status)n` přetypování (§9.4) a `Point { ... }` vždy hodnota struktury. Stejně jsou rezervovaná jména `Option`, `Some` a `None` (§11.1) a vestavěná funkce `panic` (§14.4).

### 3.3 Klíčová slova

```
if else while do for break continue return mut own true false type fn struct copy impl this match try foreach in enum const static unsafe undefined trait where use pub as extern asm includeStr includeBytes
```

`union` je klíčové slovo jen v deklaraci (`union Jméno`, §9.6), `req` a `ens` jen za hlavičkou funkce (§8.5). `undefined` je vyhrazené a nic neznamená (§15.7).

### 3.4 Literály

| Druh | Příklady |
|------|----------|
| Celé číslo | `42`, `1_000_000`, `0xFF`, `0b1010`, `0o17` (osmičkově) |
| Desetinné číslo | `3.14`, `1_000.5`, `2.5e-3`, `1e9` |
| Bool | `true`, `false` |
| Znak | `'A'`, `'č'`, `'\n'`, `'\''`, `'\u{1F600}'` (typ `char`) |
| Bajt | `b'A'`, `b'\n'`, `b'\xFF'` (typ `u8`) |
| Řetězec | `"ahoj"`, escape sekvence `\n \t \r \0 \\ \" \'`, `\x41` (nejvýš `\x7F`), `\u{263A}` |

Číselný literál nemá pevný typ; přizpůsobí se typu, který je na daném místě potřeba (`u8 x = 200;`). Bez nápovědy je celé číslo `i32` a desetinné `f64`. Kompilátor kontroluje, že se hodnota do typu vejde. S exponentem je číslo vždy desetinné, jako v Rustu: `1e9` je 1 krát 10 na devátou, `1e-3` je `0.001`; `i32 x = 1e9` je chyba, piš `(i32)1e9`. Chyba je i desetinné číslo, které se do typu nevejde (`1e400`, `f32 x = 1e39`). **Proměnná deklarovaná z holého celočíselného literálu dostane typ podle použití, jako v Rustu:** v `mut i := 0; while (i < a.len) { ... }` je `i` typu `usize`, v `n := 5; u8 b = n;` je `n` typu `u8`; rozhodne první použití, které potřebuje jiný celočíselný typ, jinak je `i32`. Bajtový literál je vždy `u8` (`b'A'` je číslo 65), jako v Rustu. Znakový literál obsahuje právě jednu hodnotu Unicode (scalar value); escape sekvence jsou stejné jako v řetězcích (`\x` jen do `7F`, `\u{...}` do `10FFFF`, ne surrogate); bajtový literál bere znak ASCII nebo `\x00`–`\xFF`.

### 3.5 Operátory a interpunkce

```
+ - * / %   == != < > <= >=   && || !   ? :
= := += -= *= /= %=   ++ --
. ::   ( ) { } [ ] , ; =>   .. ..< $
```

`::` se používá na všechno, co patří **typu** nebo **modulu**: funkce struktury (`Point::origin()`, `List<u8, 16>::new()`), varianty enumu (`Color::Red`, `Shape::Circle(2.5)`, i ve vzorech), funkce enumů (`Status::from(n)`, `Color::count()`), vestavěné funkce typů (`i32::parse(s)`) a funkce, které vestavěnému typu dá `impl` traitu (`string::format(...)`, `i32::default()`), funkce typového parametru (`E::count()`) a věci z jiných modulů (`use std::heapless::List;`, `physics::Body`, `m::sqrt(x)`, kapitola 17). `.` je jen pro **hodnoty**: pole a metody (`p.x`, `p.sum()`, `c.index()`) a prvky n-tice (`t.0`). Staré zápisy `Point.origin()`, `Color.Red`, `i32.parse(s)`, `use std.math;` a `m.sqrt(x)` dají chybu s nápovědou napsat `::`; `::` za hodnotou (`p::sum()`) dá nápovědu napsat `.`.

Před hodnotou `&x` / `&mut x` vytvoří výpůjčku a `*r` je hodnota za ní (§7.5); u ukazatelů získá adresu a čte přes ni (kapitola 15). Mezi dvěma hodnotami je `&` bitový AND (§14.5). Starý zápis výpůjček (`r->x`, `@x`, `ref T`) už neplatí; kompilátor ho pozná a vysvětlí nový zápis a nápovědu dostane i `&x` předané tam, kde se čeká výpůjčka, nebo `*x` na něčem, co není ukazatel.

---

## 4. Typy

### 4.1 Vestavěné typy

| Typ | Význam |
|-----|--------|
| `i8 i16 i32 i64 i128` | celá čísla se znaménkem |
| `u8 u16 u32 u64 u128` | celá čísla bez znaménka |
| `isize usize` | celá čísla podle platformy (64 bit) |
| `f32 f64` | desetinná čísla |
| `bool` | `true` / `false` |
| `char` | jeden znak Unicode (Unicode scalar value, 4 bajty), jako Rustí `char`; kopíruje se jako číslo |
| `string` | text v UTF-8, který se jen čte: literál nebo půjčený text (jako Rustí `str`, §4.5) |
| `void` | žádná hodnota (jen jako návratový typ) |

Vestavěné aliasy nejsou (žádné `int` ani `double`) a **nejsou ani implicitní převody**: `i32` a `i64` nejde míchat. Čísla se převádějí výslovně přetypováním, `(i64)x` (§12.1).

**`char`** je `Copy`, `Equatable`, `Comparable` (podle svého čísla: `'a' < 'b'`) a `Printable` (`println("{0}", c)` ho vypíše v UTF-8, `c.toString()`). Není to číslo: `(u32)c` dá jeho číslo (do libovolného celočíselného typu; menší typ si nechá dolní bity, `(u8)'\u{1F600}'` je 0), a na `char` jde převést jen `u8`: `(char)b`, `(char)65` (literál je pak `u8`), jako v Rustu. Jiná čísla nemusí být znaky.

### 4.2 Další typy

| Typ | Příklad | Kapitola |
|-----|---------|----------|
| typ funkce | `i32 fn(i32, mut i32)` | 8 |
| vlastní text | `String`, `String<16>` | 4.5, 17.6, 17.7 |
| n-tice | `(i32, string)` | 10 |
| výsledek | `Result<i32, string>` | 11 |
| struktura | `Point` | 9 |
| výčet (enum) | `Color`, `Shape` | 9.4 |
| pole, slice | `i32[3]`, `i32[2][3]`, `i32[]` | 4.4 |
| ukazatel | `*const i32`, `*mut u8` (přes ukazatel jde zapisovat); proměnná `*mut u8 p` / `mut *mut u8 p` (i samotný ukazatel jde změnit) | 15 |

Výpůjčka **není součástí typu**. Jestli proměnná svou hodnotu vlastní, nebo si ji půjčuje, vyplývá z toho, jak byla deklarovaná (kapitoly 6 a 7). Návratový typ říká, jestli funkce dává novou hodnotu (`own T`), výpůjčku (`T`) nebo výpůjčku k měnění (`mut T`), kapitola 7.6.

### 4.3 Aliasy typů

```
type Count = i32;
type Op = i32 fn(i32);
type Total = Count;      // alias může ukazovat na jiný alias
```

Alias je jen jiné jméno; `Count` a `i32` jsou stejný typ. Aliasy lze deklarovat v libovolném pořadí. Chybou je přejmenování vestavěného typu, dvojí definice aliasu i kruh (`A -> B -> A`).

### 4.4 Pole a slicy

Pole má **pevnou délku**, která je součástí jeho typu. Prvky jsou uložené přímo v něm (žádná halda). Seznam, jehož délka se mění až do pevné kapacity, je `List<T, N>` z `std::heapless` (§17.6); seznam, který roste na haldě, je `List<T>` z `std::heap` (§17.7).

```
i32[3] a = [1, 2, 3];        // hodnoty oddělené čárkami: jejich počet musí odpovídat typu
b := [0; 100];               // `[hodnota; počet]`: i32[100], samé nuly
i32[2][3] grid = [0; 2, 3];  // 2 řádky po 3; totéž co [[0; 3]; 2]
names := ["Jan", "Eva"];     // string[2]
i32[3] c;                    // zatím bez hodnoty: `c = [...]` později (§5.1); výchozí hodnoty nejsou
```

- Čárky vyjmenovávají hodnoty; `[hodnota; počet]` jednu hodnotu opakuje. Počet musí být známý při překladu: číslo, celočíselná konstanta nebo výraz s nimi, i s voláním `const fn` (`[0; MAX * 2]`, `[0; seats(5)]`, §5.2; stejně tak v typu, `i32[seats(5)]`) a hodnota musí být kopírovací typ: struktury a texty se vypisují čárkami.
- Typ lze napsat (`i32[3] a = ...;`, jako každá deklarace s typem a `=`), nebo odvodit (`a := [1, 2, 3];`). Typ se hledá ve všech hodnotách, takže `[None, Some(3)]` je pole `Option<i32>`. Prázdné pole potřebuje typ, z deklarace (`i32[0] e = [];`) nebo z parametru (`count([])`).
- **Indexy začínají od 0.** `a[i]` se kontroluje za běhu: index mimo pole zastaví program chybou. Konstantní index mimo rozsah (`a[3]` u `i32[3]`) je chyba při překladu. **Index je `usize`, jako v Rustu**: jiný celočíselný typ se sám nepřevede (`a[(usize)i]` u `i32`, které jinde může být záporné, např. souřadnice); literál nebo proměnná z literálu se přizpůsobí.
- `a.len` je počet prvků (`usize`, jako každá délka a index, stejně jako v Rustu), vlastnost bez `( )` jako ostatní údaje pole. Nedá se změnit. (Do 2026-12 se jmenovala `.length`; starý název dá chybu s nápovědou.)
- **`$` uvnitř `[ ]` je index posledního prvku**: `a[$]` je poslední prvek, `a[$ - 1]` předposlední. Ve vnořených závorkách patří `$` nejvnitřnějšímu poli. U jiných typů znamená `$` `x.len() - 1` a potřebuje trait `Len` (`usize fn len(this)`, std::core), takže ho dostane i vlastní typ s `Len`. `a[1..$]` jde do konce a je prázdné, když má `a` jeden prvek nebo žádný: `..$` znamená `..<len`, takže se u prázdné hodnoty nepočítá `len - 1`. Spočítané `n - 1` pod nulou zastaví program (přetečení, jako v Rustu); `n.checkedSub(1)` místo toho dá `None` a `n.saturatingSub(1)` dá 0 (traity `CheckedSub` / `SaturatingSub` ze std::core, pro všechny celočíselné typy; další v §14.4).
- Změna prvku potřebuje měnitelné pole: `mut a := ...; a[0] = 5; a[1] += 2; a[2]++;`.
- **Kopírování se řídí typem prvků**: pole kopírovacích typů (`i32[3]`, pole `copy struct`) se kopíruje jako číslo (`b := a` je kopie); pole přesouvacích typů (`string[2]`, obyčejné struktury) se půjčuje, nebo předává pomocí `own`, stejně jako struktura. `own a[0]` je chyba (prvek nejde z pole vyjmout); napiš `own a[0].copy()`.
- Pole může být polem struktury (`i32[3] scores;`), návratovou hodnotou (`i32[3] fn make()`, `own string[2] fn names()`), dá se porovnat `==` / `!=` (prvek po prvku) a vypsat (`[1, 2, 3]`).

**Dva rozměry.** `i32[2][3] m` je pole 2 polí po 3 (rozměry v pořadí indexů). `m[r][c]` je prvek, `m.len` je 2, `m[0].len` je 3; řádky leží v paměti za sebou. Řádek `m[1]` jde předat tam, kde se čeká `i32[]`.

**Slicy (výřezy).** Slice je výpůjčka souvislé části pole; má typ `T[]` (bez délky) a nikdy nic nevlastní.

```
s := a[1..3];            // prvky 1, 2 a 3 (jen ke čtení)
m := mut b[0..<2];       // prvky 0 a 1 k měnění: m[0] = 9 změní b
all := a[0..$];          // celé pole
i32 fn sum(i32[] s) { ... }           // vezme pole libovolné délky, slice nebo řádek
void fn clear(mut i32[] s) { ... }    // smí měnit prvky: clear(mut b), clear(mut b[2..$])
```

- **Rozsahy**: `lo..hi` **včetně** `hi`, `lo..<hi` končí před ním; `a[2..]` (do konce), `a[..<2]`, `a[..2]` (od začátku), `a[..]` (vše). `a[2..1]` je prázdný. Rozsah mimo pole je chyba za běhu (konstantní chyba při překladu).
- **Rozsahy jsou hodnoty (jako Rustí `core::range`).** `a..b` kdekoli (proměnná, návratová hodnota, pole struktury, argument) je kopírovací struktura ze std::core, překladač jen přepíše zápis: `a..<b` = `Range<T> { start, end }` (Rustí `a..b`), `a..b` = `RangeInclusive<T>` (Rustí `a..=b`), `a..` = `RangeFrom<T>`, `..<b` = `RangeTo<T>`, `..b` = `RangeToInclusive<T>`, `..` = `RangeFull`. `..` váže slaběji než `||` (`r == (1..3)` potřebuje závorky, jako v Rustu). Mají `contains(x)`, `isEmpty()`, `print` (`1..3`), `==`. **Rozsah není iterátor** (jako nové rozsahy Rustu, RFC 3550): nikdy se nemění, takže jde použít znovu; `foreach (i in r)` si od něj vezme nový iterátor (`Iterable::iter()` → `RangeIter<T>` …, přes trait `Step` číselných typů a `char`) a `r.next()` je chyba – po krocích přes `mut it := own r.iter(); it.next();`. Přímo napsané `foreach (i in 1..10)` zůstává obyčejným počítacím cyklem; s jinými konci (`foreach (c in 'a'..'z')`) jde přes iterátor rozsahu. Znaky jdou po krocích jako v Rustu: po `'\u{D7FF}'` následuje `'\u{E000}'` (surrogáty nejsou znaky). Čísla v rozsahu berou typ podle místa, kam jde (`Range<usize> r = 2..<4;`, `s[1..3]`); stejně jako u jiných číselných literálů vezme proměnná s rozsahem typ z prvního použití (`r := 2..<4; s[r]` z ní udělá `Range<usize>`), a když nic jiného neříká, je `Range<i32>`.
- Rozsahy smí indexovat jakýkoli typ: `impl Index<Range<usize>> for Row`, `impl Index<RangeInclusive<usize>> for Row` …; std::core to dělá pro `string` (všech šest druhů).
- Slice dodržuje pravidla výpůjček z kapitoly 7: dokud se slice používá, pole nejde měnit (u `mut` slicu ani číst); dva `mut` slicy jednoho pole nejde používat současně.
- Parametr `i32[] s` čte, `mut i32[] s` mění prvky volajícího; volání se značí jako obvykle: `sum(a)`, `clear(mut a)`. Pole kopírovacích prvků se při předání jako slice půjčí (nekopíruje). Funkce smí vrátit část parametru: `i32[] fn inner(i32[] s) { return s[1..$ - 1]; }`.
- **`&T[]` a `&mut T[]` jsou stejná výpůjčka zapsaná s `&`** (v Rustu `&[T]` a `&mut [T]`, §7.5): `i32 fn sum(&i32[] s)` se volá `sum(&a)`, `void fn clear(&mut i32[] s)` se volá `clear(&mut b)` nebo `clear(&mut b[2..$])`.
- Výpůjčka celého pole `&T[N]` se hodí tam, kde se čeká slice `T[]` (i Rust udělá z `&[T; N]` `&[T]`): `sum(r)`, `i32[] s = r;`, `return r;`, pole struktury, `sum(&[1, 2, 3])`.
- **`const` a `static` můžou být slice**: `const u8[] KEYS = [1, 2, 3];`. Jako v Rustu `const KEYS: &[u8] = &[1, 2, 3];` se pole uloží v programu jednou a slice si ho půjčuje po celý běh (§5.3).
- `T[]` bez `&` nemůže být pole struktury, prvek n-tice, typový argument, `own` parametr ani `own` návratový typ. Kde se má slice uložit, píše se `&T[]`: `struct Parser { &u8[] data; }`, `List<&i32[]>`, `Option<&mut i32[]>`. Ve 2D smí být otevřený jen první rozměr: `i32[][3]` je slice řádků po 3.
- Slicy se porovnávají přes `==` / `!=` prvek po prvku, jako v Rustu, i s polem (`s == [1, 2, 3]`) a se seznamem (`list == s`, `s == list`, §17.7).
- Slice má `.len`, `s[i]` a dá se dál krájet; nejde ho zkopírovat přes `.copy()` (jeho délka není při překladu známá).

### 4.5 Text: `string` a `String`

Flint má dva druhy textu, jako Rust `str` a `String`:

| Typ | Co to je | Paměť |
|---|---|---|
| `string` | text, který se **jen čte**: literál (`"ahoj"`), `const` nebo text půjčený funkci | literály jsou uložené v programu; `string` nikdy nealokuje |
| `String` | **vlastní text**, který se může měnit a růst | na haldě (`std::heap::String`, §17.7) |
| `String<N>` | vlastní text o nejvýše `N` bajtech | uvnitř hodnoty, bez haldy (`std::heapless`, §17.6) |

```
void fn greet(string name) { println("Ahoj, {0}!", name); }   // vezme jakýkoli text

greet("Eva");                                  // literál
mut name := own String::from("Jan");           // vlastní text na haldě
name += "ek";                                  // roste
greet(name);                                   // String se půjčí jako `string`
t := own score.toString();                     // nový text je vždy `String`
string fn size(i32 n) { return n > 10 ? "velký" : "malý"; }   // literál jde vrátit
```

- **Funkce berou `string`.** Parametr `string`, který jen čte, přijme literál, `string`, `String` i `String<N>`.
- **Nový text je `String`**: `x.toString()`, `string::format(...)` a `a + b` na textu dají nový `String` (uchová se s `own`). `s += "!"` funguje na proměnné `mut String`.
- **`string` se kopíruje, jako `&str` v Rustu**: `b := a`, předání i uložení nikdy nepotřebují `own` ani `.copy()` (`own` na něm je chyba s radou). `copy struct` i n-tice smějí mít pole `string`. Kopie `string` kopíruje jen pohled, ne text; kopie si půjčuje stejný text (§7.8).
- `string` nemůže držet nový text: `string t = n.toString();` je chyba s radou deklarovat `String`, a `s.copy()` na `string` je chyba (napište `own String::from(s)`). `String` se půjčí jako `string` všude, kde se `string` čeká: parametr, `string t = s;`, `t = p.name;`, `return p.name;` (deref coercion, níže a §16.7); platí pravidla výpůjček jako u každé výpůjčky (`t` si půjčuje `s`).
- Funkce vracející `string` smí vrátit parametr (nebo jeho část) nebo literál / `const` (žije po celou dobu běhu programu).
- `==`, `!=`, `<`, `>` porovnají libovolné dva texty (`s == "abc"`); `print` a `string::format` je vypíšou.
- **Části a bajty, jako v Rustu:** `s.len()` je délka v **bajtech** UTF-8 (`"světe".len()` je 6). `s[a..b]`, `s[a..<b]` a `s[a..$]` dají část textu (`string`, který si půjčuje stejný text); `s[i]` dá bajt jako `u8`. Indexy počítají bajty. Část, která začíná nebo končí uprostřed znaku (`"světe"[0..2]` rozpůlí `ě`), ukončí program chybou *„byte 3 is inside a character"*, index mimo text chybou *„out of bounds"*. Nic z toho není zabudované v překladači: std::core píše `impl Len for string`, `impl Index<Range<usize>> for string` (a ostatní rozsahy) a `impl Index<usize> for string` jako obyčejný kód; `s[a..b]` je `s[RangeInclusive { start = a, end = b }]`, `s[a..$]` je `s[Range { start = a, end = s.len() }]`. Chyba ukazuje do std/core.fl (Flint zatím nemá `#[track_caller]`).
- **Metody textu** (jako `str` v Rustu), napsané ve std jako `impl string` (fungují i na `String` a `String<N>` přes `Deref`): `string::fromUtf8(bajty)` (opak `bytes()`: `Result<string, Utf8Error>`, půjčuje si bajty, jako `str::from_utf8`), `isEmpty()`, `bytes()` (`u8[]`), `isCharBoundary(i)`, `get(1..3)`, `get(2..)` … (trait `TextGet<R>`, jeden impl pro každý druh rozsahu; `Option<string>`: `None` mimo text nebo uprostřed znaku, bez pádu), `find(p)` (`Option<usize>`, index bajtu), `contains(p)`, `startsWith(p)`, `endsWith(p)`, `trim()`, `trimStart()`, `trimEnd()` (bílé znaky Unicode, jako Rust), `splitAt(i)` (`(string, string)`, uprostřed znaku spadne). `toAsciiUppercase()` / `toAsciiLowercase()` (ve std::heap) dají nový `String` (mění se jen písmena ASCII, jako `to_ascii_uppercase` v Rustu). Znaky (`impl char`): `isWhitespace()`, `isAsciiDigit()`, `isAsciiAlphabetic()`, `isAsciiUppercase()`, `isAsciiLowercase()`, `toAsciiUppercase()`, `toAsciiLowercase()`, `lenUtf8()`. `split()` a `chars()` přijdou s iterátory.
- `String` je **v prelude** (§17.2, bez `use`), kromě `--no-heap`; soubor, který deklaruje nebo importuje vlastní `String` (např. `use std::heapless::String;`), používá ten svůj. Hlášky ho nazývají jen `String`.
- **Bez haldy** (`--no-heap`) jsou `toString()`, `string::format` a `+` na textu chyby (potřebují haldu); hodnoty vypište přímo přes `println("{0} a {1}", a, b)` nebo použijte `String<N>`. Ani hodnota `const`/`static` nemůže vytvořit nový text (při překladu žádná halda není); může držet literál: `const string NAME = "Flint";`.

---

## 5. Proměnné

```
x := 5;            // neměnná, typ odvozený
i32 y = 7;         // neměnná, explicitní typ
mut z := 0;        // měnitelná
mut u8 w = 200;    // měnitelná, explicitní typ
z = z + 1;         // přiřazení (jen do `mut` proměnných)
i32 a := 5;        // CHYBA: explicitní typ nejde kombinovat s `:=`
i32 later;         // zatím bez hodnoty: dostane ji později, právě jednou (§5.1)
const usize N = 4;   // známá při překladu, může být délka pole (§5.2)
```

- Proměnné jsou **ve výchozím stavu neměnné**; `mut` je dělá měnitelnými.
- Jestli proměnná hodnotu vlastní, nebo si ji půjčuje, záleží na pravé straně (kapitola 7.1): `v := list` si půjčuje, `v := "text"` vlastní. S explicitním typem je to stejné: `string s = name;` si půjčuje `name`.
- `:=` deklaruje s odvozeným typem, `Typ jméno = hodnota;` s explicitním typem, `jméno = hodnota;` přiřazuje.
- **Shadowing není dovolený:** jméno nejde znovu deklarovat, dokud je viditelné. **[OTEVŘENÉ]**
- Proměnná se nesmí jmenovat stejně jako funkce nebo globální proměnná.

### 5.1 Proměnné, které dostanou hodnotu později

Jako v Rustu jde proměnnou s explicitním typem deklarovat **bez hodnoty**. Překladač zkontroluje každou cestu funkcí:

```
string title;                  // zatím bez hodnoty
if (big) {
    title = "Big";
} else {
    title = "Small";
}
println("{0}", title);                  // v pořádku: nastavená na každé cestě

i32 x;
x = 1;
x = 2;                         // chyba: `x` už hodnotu má (není `mut`)

mut i32 total;                 // s `mut` jde nastavit znovu
total = 0;
total += 5;
```

- Čtení proměnné (i `x.pole`, `x[i]`, `x++`, půjčení) dřív, než má hodnotu, je chyba při překladu: „`x` is used before it gets a value“. Když hodnotu dostane jen na některých cestách (`if` bez `else`, uvnitř cyklu), chyba říká, že se **možná** používá dřív, než má hodnotu.
- Proměnná **bez `mut`** dostane hodnotu **právě jednou**. Druhé `=` nebo `=`, které může proběhnout podruhé (po `if`, který ji možná nastavil, nebo v cyklu), je chyba při překladu. `while (true) { x = 1; break; }` je v pořádku, protože přiřazení proběhne jednou.
- S `mut` jde proměnnou nastavit znovu, ale i tak musí mít hodnotu, než se přečte.
- Výchozí hodnoty nejsou: Flint proměnnou nikdy nevyplní nulami. Pole deklarované bez hodnoty (`i32[3] a;`) dostane všechny prvky najednou: `a = [1, 2, 3];` (`a[0] = 1;` předtím je chyba).

### 5.2 Konstanty: `const` a `const fn`

**`const`** je hodnota známá při překladu. Jde ji deklarovat na nejvyšší úrovni souboru (globální) i uvnitř funkce a jde ji použít jako délku pole nebo počet:

```
const i32 SIZE = 4;
const i32 fn square(i32 x) { return x * x; }

void fn main() {
    const i32 HALF = SIZE / 2;
    i32[HALF] a = [0; HALF];
    const i32 AREA = square(SIZE);
}
```

- **Každé použití `const` je nová hodnota**, jako by tam byl napsaný literál (jako `const` v Rustu): `h := own H { s = NAME }`, `mut s := NAME;` vlastní svůj text; `own NAME` není potřeba. `const` nemá vlastní adresu (`&NAME` si půjčí novou hodnotu, §7.5) a nikdy se nemění.
- **Hodnota známá při překladu** smí používat literály, operátory, přetypování, pole, n-tice, struktury, hodnoty výčtů, jiné `const` a `static` (v libovolném pořadí, ale ne v kruhu) a volání funkcí **`const fn`** a vestavěných funkcí (`T::parse`, `copy`, ...; ne `toString`, `string::format` ani `+` na textu, které potřebují haldu, §4.5). Proměnná, `static mut`, `print`, lambda, funkce jako hodnota nebo `try` tam je chyba při překladu.
- **Délky polí a počty** mohou být libovolná celočíselná hodnota známá při překladu, jako v Rustu, v hodnotě i v typu: číslo, `const`, výraz (`[0; MAX * 2]`, `i32[MAX * 2]`), volání `const fn` (`[0; seats(5)]`, `i32[seats(5)]`, `u8[mem::sizeOf<Header>()]`) i `const` z čehokoli z toho:

```
const i32 fn seats(i32 rows) { return rows * 6; }
const i32 TOTAL = seats(5);

i32[TOTAL] all = [0; TOTAL];          // 30
i32[seats(2)] front = [0; seats(2)];  // 12, stejný typ jako i32[12]
struct Bus { bool[seats(8)] taken; }
```

  Délka se spočítá během kontroly typů. Dva typy se stejnou délkou jsou tentýž typ, ať je délka zapsaná jakkoli. Délka, která je záporná, nevejde se nebo při výpočtu selže (`panic`, dělení nulou), je chyba při překladu na tom místě; stejně tak délka, která potřebuje sama sebe (`const usize A = [0; A].len;`: *"the length of this array depends on itself"*). Proměnná nebo přímo jmenovaný `static` je chyba s nápovědou na `const`. **Typový parametr smí být délkou jen samotný** (`T[N]`, `[v; N]`), jako v Rustu: `[0; N * 2]`, `i32[N + 1]` a `u8[mem::sizeOf<T>()]` jsou chyby.
- **`const fn`** (`const i32 fn f(...)`, i metody `const i32 fn sum(this)`, `pub const ...`) je funkce, která smí běžet při překladu. Její tělo smí volat jen jiné `const fn` a vestavěné funkce a nesmí vypisovat, používat `static mut` (číst ani zapisovat), volat funkci předanou jako hodnotu ani volat metody traitů u typového parametru kromě vestavěných `compare` / `equals` / `toString`. Smí používat cykly, lokální proměnné (i `mut`), `const`, `static` a `panic`. `const fn` jde volat i normálně za běhu programu. Funkce z `std::math` jsou `const fn`.
- **Hodnoty se počítají při překladu programu**, jako v Rustu: hodnota, která se nevejde do svého typu, dělení nulou, index mimo meze nebo `panic` v hodnotě `const` nebo `static` je chyba překladu, která ukáže místo (*„the value of `A` cannot be computed: division by zero“*). Ve funkci bez typových parametrů to platí i pro její místní `const`.

- **Parametry `const`** (`void fn say<Args...>(const string fmt, Args... args)`): argument musí být známý při překladu – literál, `const` nebo `const` parametr funkce kolem (`f(fmt)` ho předá dál). Typ je číslo, `bool`, `char` nebo `string`; takový parametr se jen čte (ne `mut`/`own`). Za běhu je to obyčejný parametr.
- **Bloky `const { ... }`** (inline `const` z Rustu) běží při překladu, jednou pro každé volání s hodnotami `const` parametrů a počtem hodnot balíku (`args.len`, §16.9), i přes volání, která je předávají dál (`inner(fmt, args...)`). Smí používat `const` hodnoty, `const` parametry, `args.len` a volat `const fn`; hodnota běžícího programu, `return`, `break` nebo `continue` (ven z bloku) je chyba. `panic` (nebo jiná chyba za běhu) uvnitř je **chyba při překladu u volání** (`a check of `say` that runs when compiling fails: ...`) s poznámkou, kde selhala. V běžícím programu blok nedělá nic. Intrinsiky textu `textLen` a `textByte` (§17) jsou `const`, takže `const fn` umí číst text (např. zkontrolovat formátovací text):

```
const usize fn holes(string s) {
    mut usize n = 0;
    mut usize i = 0;
    unsafe {
        while (i < textLen(s)) {
            if (textByte(s, i) == b'{') { n++; }
            i++;
        }
    }
    return n;
}
void fn say<Args...>(const string fmt, Args... args) where Args : Printable {
    const { if (holes(fmt) != args.len) { panic("the text has another number of {} than values"); } }
    ...
}
say("{} {}", 1, 2);      // v pořádku
say("{}", 1, 2);         // chyba při překladu u tohoto volání
```

### 5.3 Globální proměnné: `const` a `static`

Proměnná deklarovaná mimo funkce je **globální**: může ji používat každá funkce (i lambda). Jako v Rustu se globální proměnná vždy deklaruje s **`const`** nebo **`static`** a její hodnota je vždy známá při překladu. `:=` mimo funkce nejde.

```
const i32 SIZE = 4;                        // vloží se na každé místo použití; může být délka pole
static i32[SIZE] PRIMES = [2, 3, 5, 7];    // uložená jednou
static string GREETING = "Hello";
static i32 AREA = square(SIZE);            // `square` musí být `const fn`
static mut u32 counter = 0;                // může ji měnit každá funkce, jen v `unsafe { }`
static mut u8[1024] buffer = [0; 1024];

void fn tick() {
    unsafe { counter++; }                  // čtení i změna `static mut` potřebuje `unsafe`
}
```

| Tvar | Dá se měnit | Uložení |
|---|---|---|
| `const T NAME = v;` | ne | vloží se na každé místo použití (jako literál) |
| `static T NAME = v;` | ne | jednou; použití ji čtou (přesouvací typ se půjčuje) |
| `static mut T name = v;` | ano, z každé funkce, jen uvnitř `unsafe { }` | jednou |

- **`static` vs. `const`:** `static` existuje jednou a každé použití ji čte (půjčuje si ji), takže ji nejde uložit ani předat bez `.copy()`: `h := own H { s = NAME.copy() }`. V nativním překladači je `static` „jedna kopie v paměti, používaná odkazem“ (má jednu adresu), `const` „zkopíruje se do kódu na každé místo použití“.
- Hodnota globální proměnné (i počáteční hodnota `static mut`) se řídí pravidly pro hodnoty známé při překladu (§5.2). Hodnota spočítaná za běhu (načtení souboru, dotaz na uživatele) patří do proměnné v `main`, která se předává dál. **[OTEVŘENÉ]** globální proměnná nastavená jednou za běhu, jako `OnceLock` v Rustu, může přijít později ve standardní knihovně.
- Staré tvary jsou chyby s nápovědou: globální proměnná bez `const`/`static` (`i32 X = 1;`, `mut i32 x = 0;`), `inline` (teď `const`) a `readonly` (zrušené).
- **Globální proměnné vždy vlastní svou hodnotu.** `own NAME` a uložení `static` přesouvacího typu jinam (`take(own W)`, `H { s = W }`, `return W` z funkce vracející výpůjčku) jsou chyby: použij `NAME.copy()`. `g = hodnota;` do `static mut` potřebuje vlastněnou hodnotu, stejně jako pole struktury. Lokální proměnná ani parametr se nesmí jmenovat jako globální proměnná, globální proměnná ne jako funkce nebo typ.
- **`static mut` potřebuje `unsafe`** (jako v Rustu): každé čtení nebo změna `static mut` mimo `unsafe { }` je chyba při překladu s nápovědou na `unsafe`. Jen adresu (`&raw mut st`) jde vzít kdekoli. Každá funkce a každé vlákno ji může kdykoli změnit, takže programátor označí místa, kde ověřil, že je to v pořádku. Bezpečný sdílený stav pro vlákna (atomické typy, mutex, hodnota nastavená jednou) je v `std::sync` (§17.8). `static` a `const` bez `mut` se nemění a `unsafe` nepotřebují; protože `static` vidí všechna vlákna, musí mít jeho typ trait `Sync` (§16.7).
- **`static mut` se nikdy nepůjčuje** (jako v Rustu 2024): `s := buf[0..2]`, `m := mut buf`, `f(mut buf)`, `foreach (mut x in buf)`, `w := W` (přesouvací typ) a metody (`cur.grow()`, `cur.get()`) jsou chyby při překladu. Uvnitř `unsafe` se její hodnota čte a zapisuje přímo – `counter++`, `buf[i] = 1`, `x := buf[i]`, `st.x = 5`, `st = S { ... }`, `snap := buf` (kopie kopírovacího typu), `println("{0}", buf)` – nebo přes ukazatel: `p := &raw mut st; (*p).grow();`. `&st` a `&mut st` (i `&buf[i]`, `&st.x`) jsou chyby i uvnitř `unsafe`: napiš `&raw const` / `&raw mut` (§15.8). Protože ji nic nemůže držet půjčenou, nemůže se `static mut` změnit pod výpůjčkou.
- **Globální slice** (`const T[] A = ...;`, `static T[] A = ...;`) si půjčuje pole, které žije po celý běh programu: pole napsané přímo tam (uloží se jednou), jiné globální pole nebo slice, část `static` (`S[0..1]`), nebo `includeBytes`. Funkce ho může vrátit jako `&'static T[] fn`. Pole má adresu, i když je slice `const` (`&A[0]`, `*const T p = &A[0];`), protože při každém použití se vloží jen slice sám; totéž platí za `const &T`. Slice, který vrátí volaná funkce, použít nejde a `static mut` nemůže být slice (zatím).
- **Výpůjčka `&T` jako globální hodnota** funguje jako v Rustu: `const &i32[3] A = &[1, 2, 3];` uloží hodnotu jednou pro celý program (i hodnotu z `const fn`: `&make()`), `const &Config C = &DEFAULTS;` si půjčí jiný `static`. `&JMENO` u `static mut` a `&mut` jsou tu chyby.
- Zatím ne: `static` uvnitř funkcí, vracení výpůjčky globální proměnné z funkce, lambda jako hodnota globální proměnné.

### 5.4 Soubory v programu: `includeStr`, `includeBytes`

```
const string MAP = includeStr("map.txt");
const u8[] LOGO = includeBytes("logo.png");
```

Překladač soubor přečte a jeho obsah uloží do programu (v Rustu `include_str!` a `include_bytes!`); hotový program už soubor nepotřebuje.

- `includeStr("soubor")` je `string`, stejně jako obsah napsaný v uvozovkách, takže může stát všude, kde textový literál: jako formátovací text (`print(includeStr("help.txt"))`) nebo v `asm(...)`. Soubor musí být v UTF-8. Nic se v něm nemění (konce řádků ani značka BOM).
- `includeBytes("soubor")` je `&u8[N]`: výpůjčka pole, která má délku souboru v typu a platí po celý běh programu (v Rustu `&'static [u8; N]`). Jeho bajty se nedají měnit. Jako každá taková výpůjčka se hodí tam, kde se čeká slice `u8[]`, takže délku není nutné psát: `const u8[] LOGO = includeBytes("logo.png");`. Když se délka napíše, překladač zkontroluje i velikost souboru: `const &u8[1024] FONT = includeBytes("font.bin");`.
- Obojí jde použít i ve funkci: `help := includeStr("help.txt");`. Každé použití čte soubor při překladu znovu, takže soubor používaný na více místech patří do `const`.
- **Cesta se počítá od složky zdrojového souboru**, ve kterém stojí, jako v Rustu; `/` funguje na každém systému.
- Cesta musí být **textový literál**: proměnná nebo `const` je chyba, protože se soubor čte dřív, než má cokoli hodnotu.
- Chybějící nebo nečitelný soubor je chyba při překladu. Změněný soubor se vloží znovu při dalším `flint build` / `flint run`.
- Jsou to slova jazyka (jako `asm`), ne funkce ze `std`: každý program i knihovna je používá stejně a nic jiného se tak jmenovat nemůže.

### 5.5 Pro co se program překládá: `cfg(...)`

```
const string SEP = cfg(targetOs = "windows") ? "\\" : "/";

if (cfg(all(unix, not(targetOs = "macos")))) { ... }
```

`cfg(...)` je `bool` známý při překladu (v Rustu `cfg!(...)`, tady bez `!` jako `includeStr`). Může stát všude, kde může stát `true`, i v hodnotě `const`, v `const fn` a v `const { }`.

- Podmínky: `targetOs = "linux"`, `targetFamily = "unix"`, `targetArch = "x86_64"`, `targetPointerWidth = "64"`, krátké `windows` a `unix`, `test` (program s testy, §18.6), `true` a `false`, a `all(...)`, `any(...)`, `not(...)`. Hodnoty jsou stejná slova jako v Rustu; čip bez systému má `targetOs = "none"`.
- **Odpovídá podle cíle překladu**, ne podle počítače, který překládá: `flint build --target ...` nebo `[target]` ve `flint.toml` (§18.4), podle kterého se řídí i `flint check`. `flint run` a interpret jsou pro tento počítač.
- Jako v Rustu se u `cfg(windows) ? a : b` kontrolují a překládají obě větve, takže obě musí být správně na každém systému. Část programu vynechá atribut `#[cfg(...)]` (§5.6).
- Hodnota, kterou žádný systém nemá (`targetOs = "Windows"`), je varování, jako v Rustu. Neznámá podmínka (`target_os`) je chyba; Rust tam jen varuje, protože jeho programy si mohou přidat vlastní podmínky.
- Bere se jen `cfg(`: `cfg` může být jméno proměnné nebo pole, ale ne funkce.

### 5.6 Vynechání části programu: `#[cfg(...)]`

```
#[cfg(windows)]
use c "windows.h";

#[cfg(windows)]
i32 fn openFile(string path) { ... }

#[cfg(unix)]
i32 fn openFile(string path) { ... }

#[cfg(test)]
use std::heap::HashMap;   // potřebují ho jen testy
```

`#[cfg(podmínka)]` před částí programu, jako v Rustu: když podmínka neplatí, program se čte, jako by tam ta část nebyla. Podmínky jsou stejné jako v §5.5.

- **Kde může stát**: před deklarací (i `use`, `type`, celým `impl`, `extern "C" { }`), členem `impl` nebo traitu, příkazem nebo blokem ve funkci, polem structu, variantou enumu, ramenem `match`, parametrem, typovým parametrem (`fn f<T, #[cfg(unix)] U>`), argumentem, polem v `Point { ... }` a prvkem pole nebo tuplu. Jinde ne: ne před samotnou hodnotou (`x := #[cfg(unix)] 5;`), před `else` ani uvnitř `{ }` u `use`.
- **Když jich je před jednou částí víc**, musí platit všechny. Na pořadí s jinými atributy nezáleží.
- `#![cfg(windows)]` na začátku souboru platí pro celý soubor; když neplatí, je soubor prázdný.
- **Vynechaná část se přečte, ale nekontroluje**: musí být správně zapsaná, ale nic se v ní nedohledává. Soubor z `use` se nenačte, `includeStr` nic nečte, `compileError("...");` nic nehlásí a neznámé typy, atributy a podmínky v ní nejsou chyba.
- Generátory (`#[derive(...)]`) dostanou struct bez vynechaných polí a samy můžou `#[cfg(...)]` do svého kódu napsat.
- **`#[cfg(test)]`** je pro to, co potřebují jen testy: při `flint run` a `flint build` v programu není. Když se program někde ptá na `test`, zkontroluje ho `flint check` i editor dvakrát, s testy a bez nich, jako `cargo check --all-targets`.
- Editor vidí i vynechaný kód: přechod na definici a našeptávání v něm fungují, jako by jeho podmínka platila, a hledání odkazů i přejmenování najdou i použití v něm. Jméno v kódu, který se tu nedá přeložit pro žádný cíl (`#[cfg(false)]`, chybějící hlavičkový soubor C), se k přejmenování jen nabídne.
- Zatím není: `cfgAttr` (v Rustu `cfg_attr`, atribut s podmínkou) a vlastní podmínky.

---

## 6. Vlastnictví

### 6.1 Kopírovací a přesouvací typy

Každá hodnota má právě jednoho vlastníka. Když vlastník opustí rozsah platnosti, hodnota se uvolní.

| Druh | Typy | `b := a;` | `b := own a;` |
|------|------|-----------|---------------|
| kopírovací | čísla, `bool`, typy funkcí, `copy struct` | kopie, `a` zůstává platné | chyba – `own` není potřeba |
| přesouvací | `string`, `struct` (bez `copy`) | `b` si **půjčí** `a` (kapitola 7) | přesun, `a` už neplatí |

Nová hodnota (literál, výsledek výrazu, literál struktury, výsledek funkce `own`) vždy patří proměnné, do které se uloží. Volání funkce, která dává novou hodnotu, se označuje `own` (7.6), a stejně tak literál move typu, který dostává vlastníka:

```
name := "Flint";          // name vlastní text
total := add(1, 2);       // číslo: vždy kopie
hero := own create("Jan"); // nová hodnota z funkce `own`
p := Point { x = 1, y = 2 };                   // `copy struct`: bez `own`
jan := own Player { name = own String::from("Jan"), score = 0 };   // move typ: `own`
```

**`own` před literály.** Literál struktury, pole, n-tice nebo hodnota enumu s daty (včetně `Some(...)`, `Ok(...)`, `Err(...)`) **move typu** se označuje `own` tam, kde dostává vlastníka. Každý přesun vlastnictví je tak vidět a čtenář zároveň pozná, o jaký druh typu jde:

| Kde | Příklad |
|-----|---------|
| nová proměnná | `p := own Player { ... };`, `Player p = own Player { ... };` |
| přiřazení | `p = own Player { ... };`, `team.leader = own Player { ... };` |
| parametr `own` | `team.add(own Player { ... });` |

- `own` se píše jen před **vnější** literál; literály uvnitř jsou jeho součástí a neoznačují se: `t := own Team { leader = Player { ... } };`, `players := own [Player { ... }, Player { ... }];`, `pair := own (Player { ... }, 5);`, `x := own Some(Player { ... });`.
- Bez `own`: u copy typů (`pt := Point { x = 1, y = 2 };` – `own` je tam chyba), u dočasné hodnoty, která vlastníka nedostane (`(Player { ... }).print();`, parametr jen pro čtení `show(Player { ... })`), za `return` (funkce už říká `own`) a u variant bez dat (`Option<Player> o = None;`).
- Typový parametr `T` bez omezení `Copy` se počítá jako move typ (`own [a, b]` s hodnotami `T`).
- Volání funkcí `own` si své `own` nechávají všude, i uvnitř literálů: `Player { name = own String::from("Jan") }`.
- Chybějící nebo přebytečné `own` je chyba překladu a nápověda ukazuje opravený kód.

### 6.2 Předání hodnoty pomocí `own`

Přesun je vždy vidět: píše se `own`, v definici funkce i při volání.

```
void fn consume(own string s) { ... }

name := "Flint";
consume(own name);     // name je předané
println("{0}", name);           // CHYBA: `name` was given away and cannot be used any more
```

- `own x` předá hodnotu `x`: parametru `own`, proměnné (`b := own a;`), nebo do pole (`Person { name = own n }`). `own` označuje i volání funkce, která dává novou hodnotu: `own create(...)`, `own b.copy()`.
- `return x;` předá lokálního vlastníka implicitně (stejně končí) a `return this.value;` jeho pole; ostatní pole se uklidí.
- Předat hodnotu může jen vlastník. Výpůjčka to nejde: `own x.copy()` vytvoří nezávislou kopii.
- Přesunutá `mut` proměnná může dostat novou hodnotu a dál se používat.
- Přesun v jedné větvi `if` nebo v cyklu udělá z proměnné „možná přesunutou“; její použití je pak chyba.
- `x.copy()` vytvoří vlastněnou kopii hodnoty (struktury, `String`, seznamu, ...), takže `consume(own name.copy())` si `name` ponechá. `string` se jen čte a nekopíruje se (vlastní text vytvoří `own String::from(s)`). `copy` je funkce `own`, takže i její volání se označuje `own`.

---

## 7. Výpůjčky

### 7.1 Přehled

Výpůjčka umožňuje používat hodnotu, aniž by ji kód vlastnil. Pro čtení se nepíše nic zvláštního; označuje se jen měnění (`mut`) a předání (`own`):

| Parametr | Volání | Význam |
|----------|--------|--------|
| `T x` | `f(a)` | **čtení** – sdílená výpůjčka (kopírovací typy se prostě zkopírují) |
| `mut T x` | `f(mut a)` | **měnění** – měnitelná výpůjčka, změny se projeví u volajícího |
| `own T x` | `f(own a)` | **převzetí** – vlastnictví přejde na funkci |

| Lokální proměnná | Význam |
|------------------|--------|
| `v := a;` | `v` si půjčí `a` ke čtení (`a` jednoduchého typu se zkopíruje) |
| `v := mut a;` | `v` si půjčí `a` k měnění (`a` musí být `mut`; ne pro jednoduché typy) |
| `v := own a;` | `a` se přesune do `v` |
| `v := "text";`, `v := make();` | nová hodnota, `v` ji vlastní |

Klíčové slovo při volání musí odpovídat definici. Chybějící nebo přebývající slovo je chyba při kompilaci s nápovědou:

```
void fn show(string s) { println("{0}", s); }
void fn increment(mut i32 x) { x = x + 1; }

show(name);              // OK
increment(mut counter);  // OK
increment(counter);      // CHYBA: `increment` changes this argument, so it must be marked `mut`
show(mut name);          // CHYBA: `show` only reads this argument; `mut` is not needed
```

Lambda nebo jméno funkce napsané přímo jako argument je nová hodnota a klíčové slovo nepotřebuje (§8.4).

### 7.2 Používání vypůjčených hodnot

Vypůjčená hodnota se používá úplně stejně jako vlastněná: `println("{0}", s)`, `s + "!"`, `p.x`, `p.sum()`. Neexistuje operátor dereference ani `->`.

Uvnitř funkce:

- parametr ke čtení (`T x`) nejde měnit ani přepsat;
- parametr `mut` je hodnota volajícího pod novým jménem: `x = x + 1;`, `x++`, `p.x = 5;` i `p.shift(1)` mění proměnnou volajícího;
- parametr `own` je vlastní hodnota funkce a jde libovolně měnit.

### 7.3 `mut` vlevo a vpravo

`mut` **vlevo** říká, že jde měnit samotnou proměnnou (vlastník může dostat novou hodnotu, výpůjčka může ukázat jinam). `mut` **vpravo** říká, že výpůjčka může měnit svůj cíl. Obě kombinace jsou dovolené:

```
v := a;              // výpůjčka ke čtení, vždy z a
v := mut a;          // může měnit a, vždy si půjčuje a
mut v := a;          // výpůjčka ke čtení, později si může půjčit něco jiného
mut v := mut a;      // může měnit a a později si může půjčit něco jiného
```

### 7.4 `=` mění jen samotnou proměnnou

`=` vždy mění to, co drží samotná proměnná; **hodnota, kterou si předtím půjčovala, se nikdy nepřepíše**. Pravá strana se píše úplně stejně jako v deklaraci (7.1), takže proměnná může přecházet mezi půjčováním a vlastněním:

```
mut a := "A";
b := "B";
mut v := mut a;      // půjčuje si a k měnění
v = b;               // teď si půjčuje b ke čtení
v = mut c;           // teď si půjčuje c k měnění
v = own b.copy();    // teď vlastní novou kopii
v = own b;           // převezme b
```

- Přiřadit jde jen do `mut` proměnné (`mut` vlevo).
- Když proměnná, která hodnotu vlastní, dostane novou, stará se uvolní.
- Hodnota za výpůjčkou se mění přes pole a metody: `v.x = 5;`, `v.push(1)`, `v.shift(1)`.
- Celou původní hodnotu přepíše přiřazení do jejího vlastníka: `a = own b.copy();`.
- `=` nikdy nedělá skrytou kopii přesouvacího typu; kopie se vždy píše pomocí `own x.copy()`.
- Po `if` / cyklu se proměnná, která se mohla v jedné větvi stát výpůjčkou, bere jako výpůjčka.
- Výjimkou je parametr `mut`: je to proměnná volajícího, takže `=` na něm mění hodnotu volajícího (7.2).

### 7.5 Výpůjčky s `&`: `&T`, `&mut T`

Čísla, `bool`, `string`, funkce a hodnoty `copy struct` se kopírují: `v := counter` je kopie a `v := mut counter` je chyba. Kdo si chce výpůjčku takové hodnoty nechat, píše ji jako v Rustu, s `&`. Stejný zápis funguje i pro všechny ostatní typy (`&Player`, `&mut List<i32>`):

```
mut a := 5;
mut b := 7;
&mut i32 r = &mut a;    // nebo: r := &mut a;
*r += 1;                // změní `a`: hodnota se čte a zapisuje pomocí `*`
println("{0}", r);      // 6
mut p := &mut a;        // `mut` vpředu: `p` si později může půjčit něco jiného
p = &mut b;
*p = 0;                 // změní `b`
```

- `&T` jen čte, `&mut T` i mění. Typ se píše všude stejně: u proměnných, parametrů, výsledků, polí struktur, v `List<&i32>`, `Option<&mut Player>`, `void fn(&mut i32)`. `T` může být i slice, viz níže.
- `*r` je hodnota: `*r = 5`, `x := *r`, `*r == 3`, `*q = own Player { ... }`. Hvězdička není potřeba u polí struktury, prvků a metod (`q.hp += 1`, `r[0]`, `r.toString()`), při výpisu a formátování (`println("{0}", r)`), v `match (r)` a `foreach (x in r)` a při porovnání dvou výpůjček (`r == s` porovná hodnoty). `r == 5` je chyba jako v Rustu; píše se `*r == 5`.
- **Hodnotu volajícího mění dva druhy parametrů.** Kde je v typu `&mut`, zapisuje se číslo přes `*`; kde je jen `mut`, hvězdička se nepíše. Volání se píše jako parametr:

```
void fn inc(&mut i32 p) { *p += 1; }           // inc(&mut a);
void fn inc2(mut i32 p) { p += 1; }            // inc2(mut a);
void fn heal(&mut Player p) { p.hp += 1; }     // heal(&mut player);
void fn heal2(mut Player p) { p.hp += 1; }     // heal2(mut player);
```

- Existující výpůjčka se předá svým jménem, `inc(r)`, `heal(q)`, a po volání jde dál používat (v Rustu reborrow). Hodí se i do druhého druhu parametru: `inc2(mut r)`, `heal2(mut q)` a `show(q)` pro `Player p`. Stejně do sebe zapadají `Option<&mut Player>` a výsledek funkce `mut Option<Player> fn` (§7.6). Kopie hodnoty hvězdičku potřebuje dál: `i32 x = *r;`.
- Pravidla z §7.7 platí jako u každé výpůjčky: dokud se `r` později používá, `a` se nesmí měnit (u `&mut` ani číst), `r` nesmí přežít `a` a funkce vrací jen výpůjčku toho, co půjčily její parametry (§7.6, §7.9). `&T` se kopíruje; `&mut T` se předá pomocí `own r`.
- **Půjčit jde i novou hodnotu:** `show(&5)`, `inc(&mut count())`, `&MAX` u `const`. Hodnota žije do konce příkazu, u `r := &count();` do konce bloku, jako v Rustu. `r = &count();` do starší proměnné a `return &count();` jsou chyby. `static mut` si půjčit nejde.
- **Výpůjčka konstantní hodnoty platí po celý běh programu**, jako v Rustu: `return &5;`, `return &MAX;`, `r = &(2 * MAX);`, `list.push(&5)`. Hodnota se musí skládat jen z literálů, `const` (globálních i deklarovaných uvnitř funkce), operátorů na celých číslech a polí, n-tic, struktur a hodnot enumu z nich, nebo to může být pole struktury či prvek (`&TABLE[1]`) z `const`, a nesmí potřebovat úklid. Platí to jen pro čtení: `return &mut 5;` je chyba.
- **`&mut` na `const` si půjčí dočasnou kopii**, takže `inc(&mut MAX)` hodnotu `MAX` nezmění. Překladač na to upozorní varováním; program se přesto spustí.
- **Slicy:** `&i32[]` je v Rustu `&[i32]` a `&mut i32[]` je `&mut [i32]`. Vznikne z části pole, `&a[1..3]`, `&mut a[0..<2]`, a kde se slice čeká, i z celého pole, `List` nebo slicu: `sum(&a)`, `clear(&mut list)`, `&i32[] all = &a;`. Slice `i32[] s` už výpůjčka je, takže se hodí do `&'a i32[]` tak, jak je: `return s;`, `View { data = s }`. Používá se jako každý slice (`s[0] = 1`, `s.len`, `foreach (mut x in s)`), bez `*`. Starší `i32[]` / `mut i32[]` znamená stejnou výpůjčku a volá se bez `&` (`sum(a)`, `clear(mut a)`); hodnota jedné podoby se hodí do parametru druhé: `old(s)`, `oldClear(mut s)`, `sum(&t)`. `&mut &i32[]` si půjčí samotnou proměnnou se slicem (v Rustu `&mut &[i32]`): `*s = &(*s)[1..$];` ji posune dál.
- **V generickém kódu fungují `&T` a `&mut T` pro každé `T`** a volání vypadá stejně u čísel i struktur:

```
struct Slot<T> { &mut T r; }
void fn put<T>(&mut T place, own T value) { *place = own value; }
put(&mut n, 7);                         // T = i32
put(&mut player, own newPlayer());      // T = Player
```

  Takže `match (list.getMut(0)) { Some(x) => { ... } None => { } }` dá u `List<i32>` jméno `&mut i32 x` (`*x += 1`) a u `List<Player>` jméno `&mut Player x` (`x.hp += 1`). Výpůjčka `&T` je sama `Printable`, když je `T`, ale není `Equatable`: `f<T>(T a, T b) where T : Equatable` s výpůjčkami zavolat nejde.
- Kde se čeká ukazatel, `&x` ho vytvoří: `*mut i32 p = &mut x;` (kapitola 15).

### 7.6 Co funkce vrací

Návratový typ říká, co volající dostane, a volání to zopakuje, stejně jako u parametrů:

| Deklarace | Volání | Výsledek |
|-----------|--------|----------|
| `&'a Player fn best(&'a Player a, &'a Player b)` | `w := best(&a, &b)` | **výpůjčka** parametru (výchozí) |
| `own Player fn create(string name)` | `p := own create("Jan")` | **nová hodnota**, kterou vlastní volající |
| `&'a mut Player fn pick(&'a mut Player a, &'a mut Player b)` | `x := pick(&mut a, &mut b)` | **výpůjčka k měnění** |
| `i32 fn add(i32 a, i32 b)` | `n := add(1, 2)` | jednoduché typy se vždy kopírují, neoznačují se |

```
own Player fn create(string name) {          // struct Player { String name; i32 score; }
    return Player { name = own String::from(name), score = 0 };
}

&'a Player fn best(&'a Player a, &'a Player b) {
    if (a.score > b.score) { return a; }
    return b;
}

&'a mut Player fn pick(&'a mut Player a, &'a mut Player b, bool first) {
    if (first) { return a; }
    return b;
}
```

- Funkce bez `own` vrací výpůjčku, takže potřebuje vypůjčený parametr (nebo `this`). Vrátit z ní novou hodnotu je chyba s nápovědou doplnit `own`.
- Funkce `own` vrací novou hodnotu, lokálního vlastníka (`return result;`) nebo výsledek jiné funkce `own` (`return make();`); vrácení vypůjčeného parametru je chyba s nápovědou `x.copy()`.
- Funkce `mut` vrací parametr `mut` nebo část `mut this` (`return this;`, `return a;`).
- **`return` neopakuje nic, co už říká hlavička:** za `return` se nepíše `own` ani `mut` (`return this;`, `return p;`, `return Player { ... };`). Kompilátor přesto ověří, že hodnota odpovídá hlavičce. `return mut x;` / `return own x;` je chyba s nápovědou slovo smazat.
- Při volání jsou `own` a `mut` povinné tam, kde se výsledek uchovává nebo předává dál (`:=`, `=`, argumenty parametrů `own` / `mut`, pole). Chybějící nebo přebývající označení je chyba s nápovědou. Když se výsledek jen čte – vypisuje, porovnává, předává parametru jen ke čtení, používá se jeho pole nebo metoda – označení není potřeba: `println("{0}", own_fn())`, `show(create("Jan"))`.
- `own` není dovolené u jednoduchých návratových typů (čísla, `bool`, funkce, `copy struct`): ty se vždy kopírují.
- `mut` u jednoduchého návratového typu (`mut i32 fn`) vrací **místo** hodnoty, do kterého se zapíše: `return this.values[i];`. Je určené pro `indexMut` a `derefMut` (`counts["a"] += 1`, `*c += 1`, `inc(mut counts["a"])`). Použité jako hodnota (`x := c.at(0)`, `println("{0}", ...)`) se číslo zkopíruje, bez značky. Půjčená jednoduchá hodnota (číslo, `bool`, jednoduchý enum) nikdy nezůstane v proměnné: `mut r := mut counts["a"]`, `mut r := mut c.at(0)` i `mut r := mut *g` jsou chyby překladu. Zapiš do ní přímo na místě (`counts["a"] += 10;`, `*g += 1;`) nebo ji předej parametru `mut i32` (`bump(mut counts["a"], 10)`, `inc(mut *g)`, `inc(mut c.at(0))`); taková výpůjčka platí jen po dobu volání.

**`Option` s výpůjčkou.** Funkce bez `own`, která vrací `Option<T>` přesunovaného typu, vrací `None` nebo **výpůjčku** hodnoty uvnitř, jako Rustí `Option<&T>`: `Option<Player> fn find(this, string name) { ... return Some(this.items[i]); ... }` a `mut Option<Player> fn findMut(mut this, ...)` vrací `Some(mut this.items[i])` (Rustí `Option<&mut T>`). U kopírovaného nebo generického typu se to píše s `&mut`, které funguje pro každý typ: `Option<&mut i32> fn` / `Option<&mut T> fn` a `Some(&mut this.items[i])` (§7.5). Volající ho čte jako každý `Option` (`match`, `try`, `unwrap()`, `isSome()`, `or(...)`); `p := try this.find(name);` je přímo ta výpůjčka a výpůjčka pro změnu se označí jako u volání: `p := mut try this.findMut(name);`; vazba `Some(p)` je výpůjčka a dokud žije, zdroj se nesmí měnit. `Some(x)` tam musí být místo (pole, prvek, parametr), ne nová hodnota ani lokální proměnná. U kopírovaného typu (`Option<i32> fn get(...)`) je `Option` jen pro čtení kopie jako dosud.

Lifetimy jsou skryté a odvozují se, jako lifetime elision v Rustu. Platí to pro výpůjčky (`Player fn`) i pro výsledky, které výpůjčku jen **nesou** (`string fn`, struktura s polem `string`, `Option<string>`, §7.8):

1. Metoda, která si půjčuje `this`, dává výsledek svázaný s `this`; vrátit něco vypůjčeného z jiného parametru je chyba.
2. Jinak s jedním vypůjčeným parametrem si výsledek půjčuje z něj.
3. S více vypůjčenými parametry (a bez `this`) není jasné, ze kterého si výsledek půjčuje: jako v Rustu je to chyba a podpis to musí říct lifetimem (§7.9): `string<'a> fn longer(string<'a> a, string<'a> b)`. Výsledek, který si nic nepůjčuje (`bool fn same(string a, string b)`), nepotřebuje nic.
4. Výpůjčku lokální proměnné nejde vrátit. Text, který žije po celý běh programu (literál, `const`, `static`), jde vrátit vždy.
5. Výsledek, jehož typ si půjčuje jen přes typový parametr (`own T fn remove(mut this, i32 i)` u `List<Token>`), si půjčuje to, co drží hodnoty předané volání, ne samotného příjemce (jako `T` v Rustu, který nese svůj vlastní lifetime).

### 7.7 Pravidla

1. Hodnota může mít v jednu chvíli **buď** libovolný počet výpůjček ke čtení, **nebo** právě jednu výpůjčku `mut`.
2. Výpůjčku `mut` jde vzít jen z něčeho, co se smí měnit: z `mut` proměnné, z parametru `own` nebo `mut`, nebo z výpůjčky `mut` (ta se pak půjčí dál).
3. Dokud je hodnota vypůjčená, nejde ji předat (`own`) ani měnit, a dokud je vypůjčená přes `mut`, nejde ji ani přímo číst.
4. **Výpůjčka trvá do svého posledního použití** (non-lexical lifetimes):
   ```
   mut text := "hello";
   view := text;
   println("{0}", view);      // poslední použití view
   text += "!";      // OK
   ```
   Použití je i úklid hodnoty s `Drop`: co si půjčuje, zůstává vypůjčené, dokud neskončí (§16.7).
5. Výpůjčka předaná funkci je půjčená jen na dobu volání. Předat stejnou proměnnou dvakrát s `mut` v jednom volání je chyba.
   Objekt, na kterém se volá metoda s `mut this`, se půjčí ke změně až ve chvíli, kdy metoda začne, tedy po vyhodnocení argumentů (v Rustu „two-phase borrows“). Argumenty ho proto smějí číst:
   ```
   list.push(list.len());            // OK
   player.heal(player.missing());    // OK, i u vlastních typů
   text.append(text);                // chyba: argument si `text` půjčuje dál
   add(mut list, list.len());        // chyba: `mut list` se půjčí hned
   ```
   Platí to pro objekt dosažitelný bez volání: proměnná, její pole, prvek pole nebo výřezu. `derefMut` obalu (`box.heal(box.hp)`, `list.swap(0, list.len() - 1)`) a `indexMut` nebo prvek typu `List` (`list[0].heal(list.len())`) proběhnou před argumenty, takže tam zůstává chyba jako v Rustu; ulož hodnotu nejdřív do proměnné.
6. Výpůjčka pole půjčuje jen to pole, jako v Rustu: `change(mut this.a, this.b)`, `foreach (mut x in this.items) { this.count += 1; }` i `q := &mut p.pos;`, zatímco se čte `p.name`, jsou v pořádku. Stejné pole dvakrát nebo pole a celá struktura zůstává chyba, a stejně tak volání metody na struktuře (`change(mut this.a, this.sum())`): metoda si půjčuje celé `this`. Platí to i pro pole uvnitř polí a pro části n-tice. Který prvek pole hodnot se myslí, se neví (`mut a[0]` a `mut a[1]` se potkají), pole v `union` sdílejí jedno místo a to, k čemu se jde přes `Deref` nebo indexer (`Box`, `List`, vlastní typ), půjčuje celý obal.
7. Výpůjčka z výpůjčky ukazuje na stejná data (`w := v` si půjčí to, co si půjčuje `v`); dokud se `w` používá, `v` je nemůže měnit. Stejně tak výpůjčka z pole, které samo jen půjčuje (`x := r.p`, `&r.p.score` s `&Player p;`): vypůjčený zůstává vlastník dat, i když `r` skončí. Dát pryč (`own r.p`) takovou hodnotu nejde, patří jinému.

### 7.8 Hodnoty, které si půjčují text

`string` si půjčuje text, který ukazuje. Hodnota, která drží `string`, si ten text půjčuje také – struktura s polem `string`, n-tice, `Option<string>`, `List<Token>` – aniž by se cokoli psalo (Rust by psal `struct Token<'a>`). Překladač u každé hodnoty sleduje, z jakého textu pochází:

```
struct Token { string text; i32 line; }
own Token fn token(string s) { return Token { text = s, line = 1 }; }

src := own String::from("let x");
t := own token(src);              // t si půjčuje src
mut list := own List<Token>::new();
list.push(own t);                 // teď si src půjčuje i list
drop(own src);                    // chyba: `src` je vypůjčený
println("{0}", list.len());                // ... protože ho list pořád drží
```

- Hodnota si pamatuje svůj zdroj, ať se do ní text dostal jakkoli: pole v literálu struktury (`own Token { text = src, line = 1 }`), argument uložený přes `mut` (`list.push(...)`, `map.getMut(k).unwrap().push(src)`), `*b = ...` na `Box` nebo `mem::swap(mut a, mut b)`, po kterém si každá z obou půjčuje to, co držela ta druhá. Výsledek metody s `own this` si půjčuje to, co drželo `this`.
- Dokud se taková hodnota používá, její zdroj nejde měnit ani předat; výpůjčka trvá do posledního použití jako v §7.7. `List`, `Box` a jiná hodnota s `Drop` se používá až do svého konce, kdy se uklízí (§16.7), takže její zdroj musí být i deklarovaný před ní.
- Hodnota nesmí přežít svůj zdroj: ponechat ji po konci bloku, kde zdroj končí, je chyba (`` `t` borrows `s`, which no longer exists ``).
- Literál, `const` či `static` text žije po celý běh programu, takže hodnota, která drží jen takový text, si nic nepůjčuje.
- Uložit vypůjčený text do něčeho, co žije déle (pole parametru, globální proměnná), je chyba.

### 7.9 Psaní lifetimů: `&'a T`, `Token<'a>`

Kde skrytá pravidla z §7.6 neříkají, co chcete, lifetime pojmenujte. Lifetime je jméno s `'` a jako v Rustu stojí jen na dvou místech:

- **hned za `&`**: `&'a Player p` (výpůjčka ke čtení), `&'a mut Player p` (ke změně), `&'a i32 n`, `&'a u8[] data`, `&'a this`, `&'a mut this`. Typ s lifetimem samotné výpůjčky má `&` vždy; krátké tvary `Player p` a `mut Player p` zůstávají pro všechna místa, kde lifetime není potřeba.
- **v `<>` za typem, který drží výpůjčky**: `string<'a>`, `own Token<'a> t`, `Option<string<'a>>`, `Iter<'a, T>` (lifetimy jsou první). `&'b Token<'a> t` říká obojí: token je půjčený na `'b`, jeho text na `'a`.

```
string<'a> fn pick(string<'a> text, string sep) { ... }      // výsledek si půjčuje jen `text`
&'a mut Player fn first(&'a mut Player a, mut Player b) { ... }

struct Pair<'a, 'b> { string<'a> first; string<'b> second; } // dva různé texty
struct Lexer { string<'src> text; i32 pos; }
impl Lexer {
    Option<string<'src>> fn next(mut this) { ... }           // svázané s textem, ne s lexerem
}
```

- Funkce lifetimy deklaruje tím, že je použije; `fn pick<'a>(...)` se nepíše.
- **`struct` nebo `enum` se dvěma a více lifetimy je deklaruje** za svým jménem: `struct Pair<'a, 'b> { ... }` a každé pole, které si půjčuje, pak říká, který z nich to je. S jedním lifetimem se deklarace psát může i nemusí (`struct Lexer<'src>` = `struct Lexer`) a když není napsaný žádný, má typ jeden skrytý (§7.8).
- **Lifetimy jednoho typu se sledují zvlášť**: co vyjde z `pair.first`, půjčuje si jen první text.
  ```
  string<'a> fn left(Pair<'a, 'b> p) { return p.first; }   // `return p.second;` je chyba
  a := own String::from("left");
  mut string l = "";
  {
      b := own String::from("right");
      p := own Pair { first = a, second = b };
      l = left(p);
  }                                                          // `b` tu končí, `l` to nevadí
  println("{0}", l);
  ```
- Kde je takový typ napsaný bez `<>` (`Pair p`), není známo, který je který. Výsledek, který si z něj půjčuje, pak potřebuje jména (`string<'a> fn left(Pair<'a, 'b> p)`); jiný počet jmen je chyba.
- S lifetimem na výsledku si výsledek půjčuje jen z parametrů se stejným jménem; vrátit cokoli jiného je chyba. Lifetime struktury (`'src`) váže výsledek její metody na to, co `this` drží, takže metodu jde volat znovu, zatímco se výsledek používá (`a := lx.next(); b := lx.next();`). V `impl` mají lifetimy jména ze struktury, nebo ta napsaná v jeho hlavičce (`impl Pair<'x, 'y> { ... }`).
- Jméno použité v podpisu jen jednou je chyba (nic nesvazuje; zachytí překlepy), pokud to není lifetime struktury nebo traitu. Lifetime na něčem, co si nic nepůjčuje (`i32<'a>`), je chyba.
- Lifetime smí mít i `this`, `&'a this` a `&'a mut this` (v Rustu `&'a self`): výsledek se stejným jménem si půjčuje hodnotu, na které se metoda volá. Je potřeba tam, kde by to výsledek sám neřekl: vedle jiných půjčených parametrů (`string<'a> fn pick(&'a this, string other)`) a v traitu, jehož výsledek je typ implementace (`own Iter<'a> fn iter(&'a this);` v `Iterable`), aby generický kód věděl, že `t.iter()` nemůže přežít `t`. V `impl` se to opakovat nemusí. Bez lifetimu jsou dva zápisy příjemce, stejně jako u parametrů: `this` / `mut this` a `&this` / `&mut this`. Pro volajícího v tom rozdíl není, trait může použít jeden a jeho `impl` druhý. V těle se `this.x` píše bez `*` v obou; v metodě s `&this` je `this` typu `&T`, takže se předává tak, jak je (`show(this)` pro `&T`, `return this;`), a celá hodnota je `*this` (`*this = own P { ... };`). S prostým `this` je to `show(&this)` a `this = own P { ... };`.
- `'static` je to, co žije po celý běh programu (literál, `const`, `static`): `Result<i32, string<'static>> fn parse2(string a, string b)` smí vrátit jen takový text. Totéž platí pro výpůjčku `static` (ne `static mut`): `&'static Config fn defaults() { return &DEFAULTS; }`; vrátit ji smí i funkce s parametry (`return NULL;` v indexeru, který nemá co dát).
- U lokální proměnné je lifetime povolený, ale zatím nic nepřidává; překladač ho odvodí.
- Lifetimy smí mít i traity (§16.6).
- Starší tvary s lifetimem před typem (`'a Player p`, `'a mut Player p`, `'a string s`, `own 'a Token t`) jsou chyby a nápověda ukáže nový tvar.

### 7.10 Pole, která si půjčují: `&Player p;`

Pole (nebo data varianty enumu), jehož typ začíná `&`, je **výpůjčka**; bez něj pole svou hodnotu vlastní:

```
struct View { &Player p; }                   // půjčuje si Player ke čtení
struct Edit { &mut Player p; i32 step; }     // půjčuje si ke změně
enum Pick { Left(&mut Player), Nobody }

mut pl := own Player { name = own String::from("Ann"), score = 3 };
v := own View { p = &pl };                   // `pl` je vypůjčený, dokud se `v` používá
mut e := own Edit { p = &mut pl, step = 2 }; // nic jiného zatím `pl` použít nesmí
e.p.score += e.step;                         // zapisuje do `pl`
e.p = &mut other;                            // pole si teď půjčuje `other` (`pl` se nemění)
```

- Lifetime se píše jen tam, kde je potřeba (§7.9): `&'a Player p;` ve `struct Two<'a, 'b> { &'a Player p; string<'b> note; }`. S ním i bez něj je pole tatáž výpůjčka (§7.5) a jeho hodnota se píše `&pl` / `&mut pl`.
- Struktura si půjčuje to, co její pole (§7.8), takže platí běžná pravidla: zdroj nejde měnit (výpůjčka ke čtení) ani vůbec použít (`&mut`), dokud se struktura používá, a struktura ho nesmí přežít.
- `v.p` je ta výpůjčka a `v.p.score` přes ni čte. Měnit přes ni (`e.p.score = 1`, `e.p.bump()`) jde jen s polem `&mut` a strukturou, která sama není půjčená jen ke čtení (`this`, obyčejný parametr). Proměnná k tomu jako v Rustu `mut` nepotřebuje, jen k vložení jiné výpůjčky do pole (`e.p = &mut other`).
- Strukturu s výpůjčkou `&mut` nejde kopírovat (`.copy()` je chyba, jako `&mut` v Rustu); předává se přes `own`. Struktura s výpůjčkami ke čtení je při kopii zkopíruje.
- Metoda vrací výpůjčku toho, co si struktura půjčuje: bez lifetimu si výsledek půjčuje `this` (`&mut Player fn get(mut this) { return this.p; }`). S lifetimem struktury si půjčuje přímo zdroj a `this` může skončit: `&'a mut Player fn intoMut(own this) { return this.p; }`. Jako v Rustu to chce `own this`, když je to lifetime výpůjčky ke změně (přes `this` / `mut this` by vznikly dvě výpůjčky ke změně).
- `match` na hodnotě půjčené jen ke čtení dá výpůjčku ke změně uvnitř jen ke čtení (Rustí `&&mut T`).

---

## 8. Funkce

### 8.1 Deklarace

```
i32 fn add(i32 a, i32 b) {
    return a + b;
}

void fn log(string text) {
    println("{0}", text);
}
```

- Tvar: `NávratovýTyp fn jméno(parametry) { tělo }`. `void` se píše explicitně.
- Parametry: `[mut | own] Typ jméno` (kapitola 7.1). Obyčejný parametr je ve funkci jen ke čtení, i u kopírovacích typů; pro počítání se změněnou kopií si ho zkopírujte do lokální proměnné (`mut n := x;`).
- `return` je povinný; funkce, která nevrací `void`, musí vracet hodnotu na každé cestě.
- Knihovní funkce `println("{0}", hodnota)` vypíše hodnotu (čísla, `bool`, text, enumy, pole, n-tice, struktury s `Printable`); první argument je vždy formátovací text: `println("{0} + {1}", a, b)`, `println("")` (§12.2).
- `own x.copy()` vytvoří novou, nezávislou kopii každé hodnoty, jejíž typ má trait `Clone` (§16.7): skoro všechny ho mají samy; typ s `Drop` jen z vlastního `impl Clone`. Jinak struktura metodu s tímto jménem deklarovat nemůže.

### 8.2 Typy funkcí a funkce jako hodnoty

Typ funkce je deklarace bez jména a bez jmen parametrů: `i32 fn(i32, i32)`. Režimy parametrů jsou součástí typu: `void fn(mut i32)`, `void fn(own string)`, a stejně tak druh výsledku: `own string fn(string)`, `Player fn(Player, Player)`, `mut Player fn(mut Player)`. Každé `fn(...)` udělá z typu vlevo od sebe funkci, která ho vrací:

```
i32 fn(i32, i32) f = add;        // funkce jako hodnota
i32 fn apply(i32 fn(i32) f, i32 x) { return f(x); }
i32 fn(i32) fn make(bool neg) { ... }   // vrací funkci
make(false)(5);
```

Funkce se kopírují, nejde je porovnávat ani vypsat.

Parametr, jehož funkce dává novou hodnotu, se píše `own T fn() make` (např. `void fn fill(own Config fn() load)`): funkce sama se vždy kopíruje, takže `own` před typem funkce patří k jejímu výsledku.

### 8.3 Lambdy

```
triple := i32 fn(i32 x) => x * 3;                  // krátký zápis
check := bool fn(i32 x) => { return x > 0; };      // zápis s blokem
hello := void fn() => { println("ahoj"); };
```

Lambda může používat i proměnné okolní funkce (§8.4).

V zápisu s blokem je tělo obyčejný blok: každý příkaz končí `;`, i poslední `return` před `}`, a celá deklarace končí `;` za `}`. Chybějící `;` těsně před `}` se hlásí jako `missing ;` (kdekoli v programu, nejen v lambdách).

### 8.4 Closures

Lambda smí používat proměnné okolní funkce. Jako v Rustu si je sama půjčí jen tak silně, jak její tělo potřebuje: ke čtení, k měnění (pak musí být proměnná `mut`), nebo si proměnnou vezme, když ji tělo dává pryč. Ze struktury nebo n-tice drží jen pole, která používá. S **`move`** na začátku si vezme všechno, co používá (jednoduché hodnoty zkopíruje, výpůjčka zůstane stejnou výpůjčkou):

```
limit := 10;
isBig := bool fn(i32 x) => x > limit;          // `limit` je půjčený ke čtení
mut count := 0;
mut add := void fn() => { count += 1; };       // `count` je půjčený k měnění
add();
name := own String::from("Jan");
hello := move void fn() => { println("Hello {0}", name); };   // `name` teď patří closure
```

- Platí běžná pravidla výpůjček (§7): dokud se closure ještě použije, `limit` nejde měnit a `count` nejde použít vůbec; closure nesmí přežít to, co si půjčuje.
- Closure, která něco mění, musí být při volání v proměnné `mut` (nebo se půjčuje přes `mut add`), jako v Rustu. Volání closure, která něco dává pryč, si vezme i ji samotnou: jde zavolat jen jednou.
- Drží jen použitá pole (jako v Rustu 2021): s `mut add := void fn() => { p.score += 1; };` zůstává pole `p.name` volné a `move` s `p.name` si vezme to pole a ostatní nechá. Celou hodnotu drží, když ji tělo používá celou (i voláním metody, `p.hit()`), a tam, kde části nerozlišuje §7.7 pravidlo 6 (prvek pole hodnot, `union`, přes `Box` nebo jiný `Deref`), u struktury s `#[packed]` a když by se pole muselo vyjmout z hodnoty s `Drop`. `move` s výpůjčkou (`this`, `mut Player p`) nebo s polem, které ji drží (`&mut Player p;`), předá samotnou výpůjčku: ta ke čtení se zkopíruje, ta k měnění od té chvíle patří closure, takže proměnnou nebo pole už nejde použít, jako v Rustu (bez `move` se jen půjčí); ostatní pole zůstanou volná.
- Co si closure vzala, končí s ní. Kopíruje se jako číslo, když se tak kopíruje všechno, co drží (výpůjčka ke čtení ano, k měnění ne).
- Každá closure má svůj vlastní typ, který nejde napsat. Nic se nealokuje na haldě a volá se přímo. Lambda, která zvenku nic nepoužívá, zůstává obyčejnou funkcí a hodí se do `bool fn(i32)`; closure ne.
- `move` není vyhrazené slovo: proměnná nebo funkce se tak dál může jmenovat.

Funkce přijme libovolnou funkci nebo closure přes typový parametr a jeden ze tří traitů, zapsaný jako typ funkce s výsledkem vpředu:

```
i32 fn count<F>(i32[] items, F test) where F : bool Fn(i32) {
    mut n := 0;
    foreach (x in items) { if (test(x)) { n += 1; } }
    return n;
}
void fn each<F>(i32[] items, mut F action) where F : void FnMut(i32) {
    foreach (x in items) { action(x); }
}
own String fn once<F>(own F make) where F : own String FnOnce() { return make(); }

count(items, bool fn(i32 x) => x > limit);
count(items, isOdd);                              // hodí se i obyčejná funkce
mut sum := 0;
each(items, void fn(i32 x) => { sum += x; });     // napsaná na místě: bez značky
mut addTo := void fn(i32 x) => { sum += x; };
each(items, mut addTo);                           // closure v proměnné: `mut`, jako každá jiná hodnota
```

| Trait | Co ho má | Volá se přes |
|-------|----------|--------------|
| `Fn` | closures, které jen čtou, a všechny funkce | `F f`, `mut F f`, `own F f` |
| `FnMut` | i closures, které mění, co používají | `mut F f`, `own F f` (na místě, které je `mut`) |
| `FnOnce` | každá closure | `own F f`, jednou |

- Které traity closure má, plyne z jejího těla; `Fn` zahrnuje `FnMut` a `FnMut` zahrnuje `FnOnce`. Přes `impl` je implementovat nejde (jako ve stabilním Rustu). Výsledek se označuje jako v typu funkce: `own String Fn(i32)`, `mut T FnMut()`.
- Z closure se zjistí i typové parametry: `own List<U> fn map<T, U, F>(T[] items, F f) where F : own U Fn(T)`.
- Lambda nebo jméno funkce napsané přímo jako argument parametru `mut F` / `own F` nemá značku, protože je to nová hodnota; closure v proměnné se značí `mut add` / `own add` jako obvykle.
- Closure může být v poli struktury: `struct Button<F> where F : void Fn() { F onClick; }`, volá se `button.onClick()`. Volání používá jen to pole, stejně jako `(button.onClick)()`; metoda používá celou hodnotu.

Omezení: funkce nemůže vrátit closure, kterou vytvořila, a closures různých typů nemůžou být v jednom seznamu (jejich typ nemá jméno; typ pro „libovolnou closure" je v plánu); balík `args...` v lambdě použít nejde; lambda nemůže uložit něco půjčeného uvnitř do proměnné zvenku.

### 8.5 Kontrakty: `req` a `ens`

Za hlavičkou (a za `where`) může funkce říct, co musí platit při volání, `req`, a co platí při návratu, `ens`:

```
i32 fn get(i32[] a, usize i)
    req a.len > 0, i < a.len
{
    return a[i];
}

const i32 fn square(i32 x) req x < 1000 ens result >= 0 { return x * x; }

i32 fn answer() req true { return 42; }
```

Funkce s kontraktem je **dokázaná funkce**: překladač ji dokáže už při překladu. Dokazuje se právě tohle a nic víc:

- **indexy**: každé `a[i]` a `a[x..y]` v těle je v mezích, takže ho program už nekontroluje;
- `req` každé funkce, kterou volá;
- její vlastní `ens`, u každého návratu.

Co dokázat nejde, je chyba překladu, která řekne proč, pokud možno s příkladem (`it can be 7 when the length is 3`). Přetečení, dělení nulou, `unwrap` a `panic` se **dál kontrolují za běhu**, i v dokázané funkci; cyklus nebo rekurze, které nikdy neskončí, se nehlásí.

- Překladač sleduje hodnoty tělem funkce: podmínka `if` nebo cyklu platí uvnitř, `ens` volané funkce platí po volání. Co v cyklu zůstává pravda (`i <= a.len`), si v běžných cyklech najde sám; napsat to zatím nejde.
- **Dokázaná funkce smí volat jen dokázané funkce.** Funkce stejného programu bez kontraktu se dokazuje, když ji dokázaná funkce volá, jako by měla `req true`; chyba se ukáže v ní s poznámkou, kdo ji volá. Funkci standardní knihovny (`println`, `l.push(x)`), funkci v C, funkci v proměnné ani metodu známou jen z traitu tam volat nejde. Délku `List` důkaz nezná: půjčte si jeho prvky v obyčejné funkci (`i32[] s = list;`) a dokázané funkci dejte tenhle výřez.
- **Obyčejná funkce smí funkci s `req` volat volně.** Kde překladač `req` dokáže, nic se nekontroluje; jinde se kontroluje při volání za běhu a program se zastaví s hláškou `` `get` needs `i < a.len` `` na místě volání. Stejně tak volání přes hodnotu funkce; interpret kontroluje každé volání.
- V podmínce nemají čísla velikost: `i + 1` tam přetéct nemůže. U parametru `mut` mluví `ens` o hodnotě po volání, u ostatních o hodnotě, kterou dostaly.
- Překladač nedokazuje, co kód v C nebo holé ukazatele v `unsafe` udělají s proměnnými, které nedostaly, ani co udělá `drop` volaný na konci bloku.

**`#[proof(trusted)]`** před funkcí nebo metodou říká: *ber ji jako dokázanou, ručím za to*. Tělo se nedokazuje, indexy v něm se kontrolují za běhu a jejím `req` a `ens` (pokud je má) se věří. Může být i před funkcí v C (§18.2), kterou nikdo dokázat nemůže: bez značky ji dokázaná funkce volat nesmí a kontrakt na ní je chyba. `req` se u jejích volání dokazuje nebo kontroluje jako všude jinde. `flint check --trusted` vypíše všechny funkce se značkou.

```
extern "C" {
    #[proof(trusted)] i32 fn getTime();
    #[proof(trusted)] i32 fn adc_read(i32 pin) req pin >= 0, pin < 40 ens result >= 0;
}
```

Důkazy dělá **solver**, samostatný program, který překladač spouští (jako `clang`): [cvc5](https://github.com/cvc5/cvc5/releases) nebo [Z3](https://github.com/Z3Prover/z3/releases). Je to jeden soubor (`cvc5.exe`): dejte ho vedle `flint` nebo do složky, která je v `PATH`. Překladač vezme cvc5, a když není, tak Z3; `FLINT_SOLVER` vybere jiný (`z3`, `cvc5` nebo cesta). Program bez kontraktů žádný nepotřebuje.

Když solver nenajde odpověď včas, věc dokázaná není. Každý solver je dobrý v něčem jiném, takže složitou funkci může jeden dokázat a druhý ne; chybnou funkci nepřijme žádný.

- Každé z obou slov se píše nejvýš jednou, `req` před `ens`; podmínky se oddělují čárkou a každá je `bool`. `req true` nic nepožaduje; `req` bez podmínky je chyba.
- Podmínky vidí parametry, `this`, typové parametry, globální proměnné a funkce, ne proměnné z těla. V `ens` je `result` vrácená hodnota (ne ve funkci `void`); když ho `ens` používá, nesmí se tak jmenovat parametr.
- Podmínka jen čte: nemůže nic změnit (`x++`, `mut x`), předat hodnotu pryč (`own x`) ani použít `try`.
- Hodnota struktury se v podmínce píše do závorek, `req p == (Point { x = 1, y = 2 })`, protože `{` začíná tělo (jako za `if` v Rustu).
- `req`, `ens` a `result` nejsou klíčová slova: jinde jsou to obyčejná jména.
- Kontrakty mají funkce a metody obyčejného `impl`; metody traitů je zatím mít nemohou. Může je mít i funkce `extern "C"` s tělem; když ji volá C, její `req` se kontroluje vždy.

### 8.6 Funkce uvnitř funkcí

Funkci jde napsat do těla jiné funkce, stejně jako kdekoli jinde (vnitřní `fn` v Rustu):

```
void fn main() {
    println("{0}", fact(4));             // 24

    i32 fn fact(i32 n) {
        if (n < 2) { return 1; }
        return n * fact(n - 1);
    }
}
```

- Je vidět jen v bloku, kde je napsaná, a to v celém: jde ji volat i nad místem, kde je napsaná, může volat sama sebe a funkce jednoho bloku se mohou volat navzájem. Dvě funkce v jednom bloku nesmí mít stejné jméno; funkce se jménem nějaké funkce zvenku ji tam zakryje.
- **Proměnné kolem nevidí**, ani `this`, `Self` a typové parametry okolní funkce. Co potřebuje, dostane jako parametr; closure (§8.4) proměnné vidí, ale nezavolá sama sebe. Vidí ale `const` a funkce z bloků kolem a všechno, co vidí soubor.
- Je to obyčejná funkce: může mít vlastní typové parametry, `const`, `unsafe`, `extern "C"`, kontrakt i atributy a jde použít jako hodnota (`f := fact;`). Nic nestojí: překládá se jako funkce souboru. `pub` se u ní nepíše.
- Stejně jako u funkce souboru se tak nesmí jmenovat proměnná tam, kde je funkce vidět.

---

## 9. Struktury a výčty

### 9.1 Deklarace

```
copy struct Point {
    i32 x;
    i32 y;
}

struct Person {
    string name;
    i32 age;
}
```

- Pole se píšou `Typ jméno;`. Pole může být struktura, n-tice, `Result` nebo typ funkce; pole svou hodnotu vždy vlastní.
- Obyčejná `struct` se **nikdy nekopíruje sama od sebe**, ať má jakákoli pole (i samá čísla): ve výchozím stavu se půjčuje, přesouvá se pomocí `own` a kopíruje jen výslovně přes `own x.copy()`. Přidání nebo odebrání pole proto nikdy nezmění, jak se struktura chová.
- `copy struct` je volitelné označení pro malé „matematické“ typy (`Vector2`, `Color`): kopíruje se jako číslo (`b := a` je kopie, `own` není potřeba, lokálně si ji nejde půjčit). Smí obsahovat jen kopírovací typy (čísla, `bool`, typy funkcí, jiné kopírovací struktury, n-tice kopírovacích typů); jiné pole, např. `string`, je chyba, která pole jmenuje.
- Struktura je vždy obyčejná hodnota uložená na místě (v proměnné, poli nebo n-tici), nikdy ne automaticky na haldě. Klíčové slovo `new` neexistuje. Data na haldě vznikají jen přes typy knihovny (`std::heap`: `Box`, `List`, `String`, §17.7), takže programy pro malá embedded zařízení se bez nich obejdou (`--no-heap`).
- Struktura nesmí obsahovat sama sebe (měla by nekonečnou velikost).

### 9.2 Hodnoty a pole

```
mut p := Point { x = 1, y = 2 };     // všechna pole musí být nastavená
p.x = 5;                              // p musí být `mut`
line.a.x = 99;                        // vnořená pole
r := mut jan;                         // Person je obyčejná struktura: výpůjčka ke změně
r.age = 31;                           // přes výpůjčku: stejná `.`
```

Jednotlivé pole jde číst, půjčit si ho, nebo ho **předat** z proměnné, která svou hodnotu vlastní (částečný přesun, jako v Rustu): `n := own p.name;`, `take(own p.name)`, nebo metodou s `own this` volanou na poli (`p.name.intoBytes()`). Potom:

- ostatní pole `p` jde dál používat (`p.score`), ale ne předané pole ani `p` jako celek (`show(p)`, `own p`, `p.copy()`) – chyba překladu jmenuje pole, které chybí;
- nové přiřazení do pole (`p.name = own String::from("Eva");`) udělá `p` zase celé;
- když `p` skončí, uklidí se jen pole, která ještě má.

Pole nejde předat z výpůjčky (parametr `Player p`, `r := jan`), z globální proměnné, z prvku pole ani ze struktury s `Drop` (ta se uklízí celá); pak předejte kopii: `own p.name.copy()`.

### 9.3 Metody

Metody se píšou do bloků `impl`. Stejně jako parametr je `this` ve výchozím stavu jen ke čtení:

```
impl Point {
    Point fn origin() { return Point { x = 0, y = 0 }; }   // bez this
    i32 fn sum(this) { return this.x + this.y; }            // čte
    void fn shift(mut this, i32 dx) { this.x += dx; }       // mění
}

impl Person {
    i32 fn retire(own this) { return this.age; }            // převezme osobu
}
```

| Deklarace | Volání | Co se stane s proměnnou |
|-----------|--------|-------------------------|
| `fn origin()` | `Point::origin()` | – |
| `fn sum(this)` | `p.sum()` | půjčí se ke čtení |
| `fn shift(mut this, ...)` | `p.shift(1)` | půjčí se k měnění, `p` musí jít měnit (`mut` proměnná, `mut` výpůjčka nebo `mut` parametr) |
| `fn retire(own this)` | `jan.retire()` | předá se (copy struktury se zkopírují) |

- Příjemce metody se při volání **neoznačuje** (`list.push(1)`, `jan.retire()`), stejně jako v C# nebo Javě. Checker pravidla přesto hlídá; chybová hláška ukáže na volání, které hodnotu změnilo nebo předalo.
- Metody jde volat i na dočasné hodnotě (`make().sum()`, `(Counter { n = 0 }).inc()`). Dočasná hodnota žije do konce svého příkazu (`;`) – tam se uklidí (spustí se `Drop`) – takže její výpůjčku nejde uložit do proměnné: `x := make().first();` je chyba s nápovědou nejdřív hodnotu uložit (jako „temporary value dropped while borrowed“ v Rustu).
- **Řetězení:** metoda, která vrací výpůjčku pro změnu (`mut Builder fn add(mut this, i32 n) { ...; return this; }`), ji předá dalšímu volání, jako `&mut self` v Rustu: `b.add(1).add(2);` mění `b` (musí jít měnit). Za metodou, která vrací výpůjčku jen pro čtení, nemůže následovat metoda s `mut this`.
- Metoda s `own this` potřebuje hodnotu, kterou si může vzít: proměnnou, která ji vlastní, její pole (viz 9.2) nebo novou dočasnou hodnotu. Volat ji na výsledku funkce, která hodnotu jen půjčuje (`t.first().consume()`), je chyba, jako „cannot move out of a reference“ v Rustu.
- Pole, které obsahuje funkci, se volá jako metoda: `button.on_click()`.
- Metoda a pole jedné struktury se nesmí jmenovat stejně.
- Strukturu jde vypsat a porovnat, jakmile implementuje `Printable`, `Equatable` nebo `Comparable` (kapitola 16).

**Konstanty typu** (v Rustu „associated constants“) se píšou také do `impl` a používají se jako `Typ::JMENO`, uvnitř `impl` i jako `Self::JMENO`:

```
impl Player {
    pub const i32 MAX_HP = 100;
    const usize SLOTS = 4;                              // bez `pub`: jen pro tento soubor
    const Player HERO = Player { hp = Self::MAX_HP };   // hodnota libovolného typu
}

p := own Player { hp = Player::MAX_HP };
i32[Player::SLOTS] items = [0; Player::SLOTS];          // i jako délka
```

- Pro hodnotu platí pravidla každé `const` (§5.2): je známá při překladu, každé použití je nová hodnota a smí používat jiné konstanty v libovolném pořadí. `static` v `impl` je chyba, jako v Rustu.
- Mohou je mít struktury, enumy i generické typy (`Buffer<u8, 4>::SIZE`); funguje i přes alias typu. Varianta enumu má přednost před konstantou stejného jména.
- V generickém `impl` smí hodnota používat typové parametry (`impl<T, usize N> Ring<T, N> { const usize BYTES = N * 2; }`). Jako v Rustu je taková konstanta počtem nebo délkou jen tam, kde jsou typy známé (`[0; Ring<u8, 4>::BYTES]`, ne `[0; Self::BYTES]` uvnitř `impl`). V typu (`u8[...]`) jí nejdřív dejte jméno: `const usize M = Ring<u8, 4>::BYTES;`.
- **Hodnota, kterou nejde spočítat, je chyba překladu** (§5.2). Hodnota závislá na typu se počítá pro každý typ, se kterým ji program použije; konstanta typu, kterou nic nepoužívá, se nepočítá, jako v Rustu.
- Konstanty traitů: §16.6.

### 9.4 Výčty (enum)

Enum je typ, jehož hodnota je jedna z pevného seznamu **variant**. Jednoduchá podoba funguje jako v C#; varianta ale může nést i data, jako v Rustu.

```
enum Color { Red, Green, Blue }

enum Status : u8 {          // typ čísel (nepovinné)
    Ok = 1,
    Warning = 2,
    Error = 255,
    Unknown = 0,
} = Unknown;                // výchozí varianta pro `(Status)n` (nepovinné)

enum Shape {
    Circle(f64),            // hodnoty v ( )
    Point(f64, f64),
    Rect { f64 w, f64 h },  // pojmenovaná pole v { }, zapsaná jako parametry
    Empty,                  // bez dat
}
```

**Enum bez variant** (`enum Never { }`, jako v Rustu) nemá žádné hodnoty. Znamená něco, co nemůže nastat: `std::core` má `pub enum Infallible { }`, takže `Result<T, Infallible>` je vždy `Ok` (pin GPIO, který nemůže selhat). `match` na takové hodnotě nepotřebuje žádné větve (`match (e) { }`); `: typ`, čísla ani výchozí varianta u něj nejsou dovolené.

**Hodnoty.** Varianta se píše přes `::`, jako všechno, co patří typu: `Color::Red`, `Shape::Circle(2.5)`, `Shape::Point(1.0, 2.0)`, `Shape::Rect { w = 2.0, h = 3.0 }` (všechna pole se musí nastavit, jako u struktury). Jméno enumu nesmí být jménem proměnné.

**Čtení dat – `match`.** K datům varianty se dostaneš jen přes `match`. Musí ošetřit každou variantu, nebo skončit `_` pro všechny ostatní:

```
f64 fn area(Shape s) {
    match (s) {
        Shape::Circle(r) => { return 3.14 * r * r; }
        Shape::Rect { w, h } => { return w * h; }
        _ => { return 0.0; }
    }
}
```

- Vzory: `Shape::Circle(r)` pojmenuje hodnoty popořadě (`_` jednu přeskočí, počet musí sedět); `Shape::Rect { w, h }` pojmenuje pole (libovolnou část, v libovolném pořadí); `Shape::Empty` nebo `Shape::Circle` bez jmen, když data nepotřebuješ; `_` pro všechny ostatní varianty (musí být poslední). Jméno enumu jde vynechat: `Circle(r) => ...`.
- Chyba je varianta ošetřená dvakrát, chybějící varianta (bez `_`) a větev za `_`.
- `match` si hodnotu **půjčí**: jména čtou data varianty (kopírovací typy se zkopírují) a hodnotu jde po `match` dál používat. Dokud jméno drží vypůjčenou část (např. `string`), enum nejde změnit ani předat. Nová hodnota (`match (make()) { ... }`) patří větvím, takže tam jsou její data vlastní.
- **`match (mut x)`** si hodnotu půjčí ke změně (jako `match` na `&mut` v Rustu): jména dat, která se nekopírují (`List`, `String`, struktury), jsou výpůjčky ke změně, takže `A(items) => { items.push(1); }` změní seznam uvnitř `x`. Čísla, `bool` a jiná kopírovací data jsou dál kopie (`match` je nepůjčuje); kdo je chce změnit, dá po `match` na místo novou variantu. `x` musí jít měnit (proměnná `mut`, `mut this`, parametr `mut`) a dokud jména žijí, nic jiného ho nesmí použít. Metoda s `mut this` takovou výpůjčku smí vrátit: `mut Option<List<i32>> fn items(mut this) { match (mut this) { A(l) => { return Some(mut l); } _ => { return None; } } }`.
- `match` na `Result` zůstává jako v kapitole 11 (`Ok(v)` / `Err(e)`).

**Více vzorů, krátké větve.** Jako v Rustu dá `|` do jedné větve víc vzorů a větev, která dělá jednu věc, nepotřebuje blok:

```
match (day) {
    Sat | Sun => println("volno"),
    Fri => { println("skoro"); }
    _ => println("práce"),
}
```

- Všechny vzory jedné větve musí dát stejná jména se stejnými typy, protože je větev používá pro všechny: `Circle(r) | Ball(r) => ...`; `Ok(_) | Err(_)` a vzory bez dat jde spojovat volně.
- Bez bloku má větev jeden výraz (`println(...)`), změnu (`Up => y -= 1`), `return x`, `break` nebo `continue` a končí `,` (před `}` není potřeba). Za blokem jde `,` vynechat.

**`match` s hodnotou.** Kde je potřeba hodnota, dá `match` hodnotu větve, která sedí, jako v Rustu:

```
name := match (day) { Sat => "sobota", Sun => "neděle", _ => "všední den" };
area := match (s) {
    Circle(r) => 3.14 * r * r,
    Rect { w, h } => w * h,
    Empty => return 0.0,      // ukončí celou funkci
};
```

- Může stát všude, kde výraz: `f(match (x) { ... })`, `return match (x) { ... };`, pole struktury, jiná větev.
- Za `=>` je buď hodnota, nebo blok `{ ... }` s příkazy. Hodnota bloku je jeho poslední řádek bez `;`, jako v Rustu: `Sat => { println("hurá"); "sobota" }`; hodnotu dá i `match` na posledním řádku. Blok může také odejít: `return` (vždycky ukončí celou funkci), `break`, `continue`, `panic(...)`. `;` za poslední hodnotou je chyba s radou, protože by větev nedala nic. Takový poslední řádek mají jen větve `match`, jehož hodnota se použije: funkce, uzávěry, `if` a větve `match` jako příkazu ho nemají (jinak než v Rustu), tam končí `;` každý příkaz.
- Všechny větve musí dát stejný typ. Číslo bez vlastního typu, `None` a podobné hodnoty dostanou typ podle místa (`u8 n = match ...`) nebo podle ostatních větví. Větev, která pokračuje a hodnotu nedá, je chyba, stejně jako `match`, ze kterého všechny větve odejdou.
- Hodnoty se řídí pravidly místa, kde `match` stojí, jako by tam byla napsaná každá z nich: `x := match (d) { Mon => a, _ => b };` si půjčí `a` nebo `b` (pro kompilátor obě); `Mon => own a` ji předá; nová hodnota má `own` tam, kde ho potřebuje i jinde (`x := match (d) { Mon => own make(), ... };`), a u `return` se nepíše nic. Větev, která půjčuje, a větev, která tvoří novou hodnotu, nejdou dohromady.
- Hodnota si nesmí půjčit něco, co končí s její větví: v `{ p := own make(); p }` i v `match (make()) { A(p) => p, ... }` patří hodnota větvi, napiš `own p` (u `return` jen `p`, jako jinde).
- V hodnotě `const` nebo `static` smí mít každá větev jen hodnotu. V podmínkách kontraktů (`req` / `ens`) `match` zatím použít nejde.

**Kopie, nebo přesun.** Enum **bez dat** (jen varianty jako `Red`) se kopíruje jako číslo. Enum **s daty** se řídí pravidly struktur (kapitola 9.1): nikdy se nekopíruje sám – ve výchozím stavu se půjčuje a pomocí `own` přesouvá; `copy enum Pos { At(i32, i32), Nowhere }` z něj udělá kopírovací typ, ale jen když jsou všechna jeho data kopírovací. `copy` u enumu bez dat je chyba („není potřeba“).

**Čísla.** Čísla mají jen enumy bez dat. Bez `= n` se varianty číslují jako v C#: první má 0, každá další o 1 víc než předchozí (`enum Level { Low = 10, Mid, High }` dá 10, 11, 12). Dvě varianty se stejným číslem jsou chyba. Typ za `:` musí být celočíselný a každé číslo se do něj musí vejít; bez něj kompilátor zvolí `i32` (případně `i64` / `u64`, když to čísla potřebují).

**Přetypování a `from`:**

| Zápis | Výsledek |
|-------|----------|
| `(u8)Status::Error` | číslo varianty (255); na libovolný celočíselný typ, jako přetypování celých čísel |
| `(Status)n` | varianta s číslem `n`; když ho žádná varianta nemá, **výchozí** varianta (`= Unknown;`). Bez výchozí varianty je to chyba s radou ji doplnit nebo použít `from` |
| `(Status)7` | literál musí být číslem některé varianty (jinak chyba při překladu), jako `(u8)300` |
| `Status::from(n)` | `Result<Status, string>`: `Ok(varianta)` nebo `Err("the number is not a value of Status")`; stejně jako `i32::parse` je to nová hodnota, takže se uloží s `own` (`r := own Status::from(n);`) |

`n` může být libovolného celočíselného typu. Přetypování není dovolené u enumů s daty, mezi dvěma různými enumy a z/na desetinná čísla.

**Výpis a porovnání.** `println("{0}", c)` a `c.toString()` (`String`) dají jméno varianty (`Green`) i s daty: `Circle(2.5)`, `Rect { w = 2, h = 3 }`. `==` a `!=` porovnají variantu i data. Obojí funguje, když data jde vypsat / porovnat (ne když varianta obsahuje strukturu nebo funkci).

**Pořadí varianty.** Varianty enumu bez dat se počítají od 0 v pořadí, v jakém jsou napsané – nezávisle na jejich číslech:

```
enum Day : u8 { Mon = 1, Tue, Wed, Thu, Fri, Sat, Sun }
Day::Wed.index()       // 2 (číslo `(u8)Day::Wed` je 3)
Day::count()           // 7
Day::fromIndex(6)      // Day::Sun; index mimo 0 .. count - 1 zastaví program
```

Tyto enumy mají vestavěný trait `Enum` (§16.7), takže je může používat i generický kód: `E fn last<E>() where E : Enum { return E::fromIndex(E::count() - 1); }`. Stojí na tom `Set<E>` (§17.6).

Rekurzivní enum obsahuje sám sebe přes `Box` (§17.7): `enum Tree { Leaf(i32), Node(Box<Tree>, Box<Tree>) }`.

### 9.5 Metody a traity u enumů

Enum dostává metody a traity úplně stejně jako struktura (kapitoly 9.3, 16.6):

```
impl Shape {
    f64 fn area(this) {
        match (this) {
            Circle(r) => { return 3.14159 * r * r; }
            Rect { w, h } => { return w * h; }
        }
    }
    void fn reset(mut this) { this = Shape::Circle(0.0); }   // `mut this` smí nahradit celou hodnotu
    own Shape fn square(f64 side) { return Shape::Rect { w = side, h = side }; }   // bez `this`
}

s := own Shape::square(2.0);    // funkce enumu: `Enum::jméno(...)`, jako `Point::origin()`
println("{0}", s.area());

impl Comparable for Level { i32 fn compare(this, Level other) { return (i32)this - (i32)other; } }
println("{0}", Level::Low < Level::High);   // `<` `>` teď fungují; `impl Printable` / `impl Equatable` nahradí vestavěný výpis / `==`
```

- `Shape::jméno` znamená variantu, když ji enum má, jinak funkci enumu; metoda nebo funkce se jménem varianty (nebo `from`) je chyba. `Shape::square` bez `( )` je funkce jako hodnota.
- Pravidla pro příjemce jsou stejná jako u struktur: `this` čte, `mut this` mění (proměnná musí jít měnit), `own this` hodnotu převezme.
- `impl Printable for Shape` nahradí vestavěný text (`Circle(2.5)`) v `print`, `toString()` a `string::format`; `impl Equatable` nahradí vestavěné `==`; `impl Comparable` dá `<` `>` `<=` `>=`. Generický kód s `where T : Comparable` takový enum přijme.
- Generický enum dostane `impl` jako generická struktura: `impl<T> Tree<T> where T : Printable { ... }`, `impl<T> Printable for Tree<T> where T : Printable { ... }` (kapitola 16.8).

### 9.6 Uniony

Všechna pole `union` sdílejí jedno místo, takže v něm je vždy jen jedno a union neví které (jako v Rustu a v C). Je určený pro knihovny v C a pro stavební kameny jako `MaybeUninit` (§15.7); na „jednu z několika hodnot“ slouží `enum`.

```
extern "C" union Number { i32 i; f32 f; u8[4] bytes; }

mut n := own Number { f = 1.0 };      // hodnota nastaví právě jedno pole
n.f = 2.0;                            // novou hodnotu pole jde dát vždy
unsafe { println("{0:X}", n.i); }     // čtení pole: jen v `unsafe` 40000000
```

- **Čtení** nebo půjčení pole vyžaduje `unsafe`: autor ručí za to, že bajty tam jsou hodnotou jeho typu. Dát celému poli novou hodnotu (`n.f = v;`) a `&raw const n.f` / `&raw mut n.f` ho nepotřebují. `m.t.id = 3;` přes pole s `Deref` ho čte, takže `unsafe` potřebuje.
- **Úklid:** union svá pole nikdy neuklízí. Aby se na nic nezapomnělo, smí mít pole jen typ, který úklid nepotřebuje: kopírovaný typ, `string`, slice nebo jinou výpůjčku, typ s `NoDrop` (§16.7) a pole a n-tice z nich. Cokoli jiného je chyba; zabal to do `ManuallyDrop<T>` (§15.7) a ukliď sám. Union smí mít vlastní `impl Drop`.
- `own u.f` v `unsafe` hodnotu vyjme; celý union je pak považovaný za předaný.
- Union je přesouvací typ; `copy union` (jen kopírovaná pole) se kopíruje jako číslo. Metody a traity má jako struktura a může být generický (`union Slot<T> where T : Copy { ... }`). Vypsat ani porovnat nejde, pokud na to nemá `impl`, a `.copy()` funguje jen u `copy union`.
- Velikost je podle největšího pole, zarovnání podle nejpřísnějšího. Že každé pole začíná na začátku, je zaručené jen u `extern "C" union`.
- `union` je klíčové slovo jen před jménem v deklaraci, takže metoda nebo proměnná se tak jmenovat může.
- Interpret nemá skutečnou paměť: umí přečíst číslo jako jiné stejně velké číslo (`f32` jako `i32`); jiná změna typu program zastaví chybou, funguje jen v přeloženém programu.

---

## 10. N-tice (tuply)

N-tice drží pevný počet hodnot, i různých typů, bez deklarace struktury. Je to normální hodnota: dá se uložit do proměnné nebo pole struktury, předat i vrátit.

```
(i32, i32) fn divmod(i32 a, i32 b) {
    return (a / b, a % b);
}

q, r := divmod(7, 2);       // rozložení do nových proměnných
_, rest := divmod(9, 4);    // `_` hodnotu zahodí
t := divmod(7, 2);          // nebo celá n-tice
println("{0}", t.0);                 // prvky jsou `.0`, `.1`, ...
println("{0}", t);                   // (3, 1)
mut a, b := (1, 2);         // `mut` u každého jména zvlášť
```

- Typ: `(T1, T2, ...)` s aspoň dvěma prvky; hodnota: `(a, b, ...)`. `(x)` je jen `x` v závorkách.
- Prvky se čtou a mění jako pole: `t.1`, `t.0 = 5` (když je `t` `mut`), `pair.0.1` pro vnořené n-tice, `line.from.0` ve struktuře.
- Rozložení (`a, b := hodnota;`) potřebuje právě jedno jméno na každý prvek a vytvoří vlastněné proměnné.
- `==` / `!=` porovnávají prvek po prvku (pro čísla, `bool`, řetězce a n-tice z nich). `print` vypíše `(1, 2)`.

**Vlastnictví.** N-tice kopírovacích typů (`(i32, bool)`) je kopírovací typ: kopíruje se a nikdy se nepůjčuje. N-tice obsahující přesouvací typ (`(string, i32)`, strukturu) je přesouvací typ a platí pro ni obvyklá pravidla:

```
s := own "Eva".copy();
p := own (own s, 20);          // n-tice své prvky vlastní: `s` předej (nebo `own s.copy()`)
show(p);                       // výpůjčka ke čtení – `void fn show((string, i32) p)`
birthday(mut p);               // `void fn birthday(mut (string, i32) p) { p.1++; }`
name, age := own p;            // rozložit jde jen vlastněnou n-tici
own (string, i32) fn person(string n, i32 age) {   // novou n-tici vrací `own`
    return (own n.copy(), age);
}
```

---

## 11. Chyby: `Result`

Flint nemá výjimky ani null. Funkce, která může selhat, vrací `Result<T, E>`: buď `Ok(hodnota)`, nebo `Err(chyba)`. Hodnotu uvnitř jde použít **až po ošetření chyby** – `Result` není `T`, takže `i32::parse(s) + 1` je chyba typů a zahozený `Result` (`i32::parse(s);`) je také chyba.

```
own Result<i32, string> fn readAge(string text) {
    age := try i32::parse(text);         // Err se hned vrátí volajícímu
    if (age < 0) {
        return Err("age cannot be negative");
    }
    return Ok(age);
}
```

`Result` jde ošetřit třemi způsoby:

| Zápis | Význam |
|-------|--------|
| `match (r) { Ok(v) => { ... } Err(e) => { ... } }` | ošetří oba případy; oba musí být uvedené (`_` hodnotu zahodí) |
| `try r` | hodnota z `Ok`; `Err` se hned vrátí z aktuální funkce. Funkce musí vracet `Result<..., E>` se stejným typem chyby `E` |
| `r.or(výchozí)` | hodnota z `Ok`, jinak `výchozí` |
| `r.unwrap()`, `r.expect("zpráva")` | hodnota z `Ok`; `Err` zastaví program (`panic`, §14.4) – pro chyby, které „nemůžou nastat“ |

`r.isOk()` a `r.isErr()` se jen zeptají, hodnotu nespotřebují.

**Úspěch bez hodnoty.** Funkce, která může selhat, ale nic nevrací, vrací `Result<void, E>` a končí `return Ok();` (`Ok` bez hodnoty). `try f();` a `f().unwrap();` pak jde použít jako příkazy.

**Proč tento zápis.** `match` se čte jako `switch` v C# a `match` v Pythonu a nedovolí zapomenout na chybu. `try` (slovo, ne Rustí `?`) je pro programátora v C#/Pythonu přirozené a nekoliduje s operátorem `? :`. `.or(...)` vyřeší častý případ „použij výchozí hodnotu“ jedním voláním.

**Pravidla.**
- `Ok(...)` / `Err(...)` berou typ z místa, kam jdou: návratový typ, proměnná s typem (`Result<i32, string> r = own Ok(1);`), parametr. `r := Ok(1);` je chyba (typ chyby není známý).
- `Result<T, E>` je kopírovací typ, když jsou `T` i `E` kopírovací; `Result<i32, string>` je přesouvací. Funkce, která ho vrací jako novou hodnotu, se proto píše `own Result<i32, string> fn ...` a uložení výsledku volání do proměnné se označí: `r := own i32::parse(s);`. V `match (...)`, `try`, `.or()`, `print` a operátorech značka není potřeba.
- `match`, `try`, `.or()`, `.unwrap()` a `.expect()` **`Result` spotřebují**: proměnnou, která ho vlastní, potom nejde použít (`r` je předané, jako u `own r`). Vypůjčený `Result` je nutné nejdřív zkopírovat (`own r.copy()`).
- `match` se počítá jako `if` pro `return` (funkce skončí na každé cestě, když vrací každá větev) i pro předání hodnot (hodnota předaná v jedné větvi může být potom pryč). Umí dát i hodnotu: `n := match (r) { Ok(v) => v, Err(_) => 0 };` (§9.4).
- `Result` nejde vypsat a nemá pole.

### 11.1 Chybějící hodnoty: `Option`

Flint nemá null. Hodnota, která může chybět, je `Option<T>`: buď `Some(hodnota)`, nebo `None`. Je to vestavěný generický enum (kapitola 16.8), `enum Option<T> { Some(T), None }`, takže funguje jako každý enum – s několika zkratkami jako `Result`:

```
Option<i32> fn find(i32[5] a, i32 x) {
    foreach (i in 0..<a.len) {
        if (a[i] == x) { return Some(i); }
    }
    return None;
}

Option<i32> fn findBoth(i32[5] a, i32 x, i32 y) {
    i := try find(a, x);            // `None` se hned vrátí z funkce
    j := try find(a, y);
    return Some(i + j);
}

match (find(a, 16)) {
    Some(i) => { println("{0}", i); }
    None => { println("není tam"); }
}
println("{0}", find(a, 42).or(-1));          // hodnota, nebo výchozí
if (find(a, 8).isSome()) { ... }    // také `isNone()`
```

- `Some(...)` a `None` se píšou bez `Option::` (i v `match`). Typ berou z místa, kam jdou (návratový typ, proměnná s typem, parametr, druhá strana `==`), nebo z hodnoty: `x := Some(2.5);` je `Option<f64>`, ale `x := None;` je chyba („nejde určit, co je `T`“) – napiš `Option<i32> x = None;` nebo `Option<i32>::None`.
- Ošetření: `match` (oba případy, nebo `_`), `try` (funkce musí vracet nějaký `Option<...>`; `try` na `Result` ve funkci vracející `Option` a naopak je chyba), `.or(výchozí)`, `.unwrap()` / `.expect("zpráva")` (`None` zastaví program), `.isSome()`, `.isNone()`. Na rozdíl od `Result` jde `Option` **vypsat** (`Some(3)`, `None`) a porovnat pomocí `==`, když to jde s `T`.
- `match` `Option` **půjčuje** jako každý enum (§9.4): `Some(s)` hodnotu čte a `Option` zůstane použitelný. `try` a `.or()` ho spotřebují, stejně jako u `Result`.
- **Kopírovat, nebo přesouvat – jako `Result`:** `Option<T>` je kopírovací typ, když je kopírovací `T` (`Option<i32>`, `Option<*const u8>`), jinak přesouvací: `own Option<string> fn nickname(...)`, `n := own nickname("Robert");`.
- **Místo nulového ukazatele:** `Option<*mut u8> p = Some(&mut buf[0]);` / `Option<*const u8> q = None;` – ukazatel uvnitř jde použít až poté, co `match` ověří, že tam je.
- `Option` nejde předefinovat a nemůže dostat `impl` (všechno výše už má).

---

## 12. Standardní knihovna: převody

Implicitní převody nejsou; čísla a text se převádějí funkcemi knihovny (zatím vestavěnými v kompilátoru, později v `std/`). Jména funkcí a metod se píšou **camelCase**.

| Volání | Výsledek |
|--------|----------|
| `x.toString()` | text tisknutelné hodnoty (`42`, `2.5`, `true`, `Green`, struktura s `Printable`); nový `String` (§4.5) |
| `i32::parse(text)` | `Result<i32, string>`; funguje pro všechny celočíselné typy, `f32`, `f64` a `bool` (`u8::parse`, `f64::parse`, `bool::parse`) |
| `string::format(text, hodnoty...)` | nový `String` s doplněnými hodnotami, jako `string.Format` v C# a Rustí `format!` (oddíl 12.2); `println(text, hodnoty...)` stejný text rovnou vypíše |

```
s := own count.toString();
println("{0}", "Skóre: " + score.toString());   // nebo: println("Skóre: {0}", score)
n := i32::parse(vstup).or(0);
```

`parse` ignoruje mezery kolem čísla a přijme úvodní `+` / `-`. Chyba je `string` (pevný text, takže nepotřebuje haldu) a říká, co je špatně: `the text is not a valid i32`, `the number does not fit into u8`, `a negative number does not fit into u8`. Chyba nesouladu typů mezi čísly a textem tyto funkce sama navrhne.

### 12.1 Přetypování mezi čísly: `(T)x`

Číslo se převede na jiný číselný typ přetypováním ve stylu C#: cílový typ v závorkách před hodnotou.

```
x := 7;
polovina := (f64)x / 2.0;     // 3.5
n := (i32)2.9;                // 2
velke := (i64)pocet * 1000;   // přetypuje se jen `pocet`, násobí se už jako i64
prumer := (f64)soucet / (f64)delka;
```

- Přetypování je **prefixový operátor**, jako `-x`: váže těsněji než `* / + -`, takže `(f64)a / b` přetypuje jen `a`. Postfixové části patří k hodnotě: `(f64)p.x` přetypuje `p.x`, `(f64)f(x)` výsledek volání. Celý výraz se přetypuje v závorkách: `(f64)(a / b)`.
- Povoleno: mezi libovolnými číselnými typy (`i8` ... `u128`, `isize`, `usize`, `f32`, `f64`), na stejný typ a z `bool` na celé číslo (`true` → 1, `false` → 0).
- Nepovoleno (chyba při překladu s nápovědou): číslo → `bool` (napiš `x != 0`), `bool` → desetinné číslo, cokoli ↔ `string` (použij `x.toString()` / `i32::parse(text)`), přetypování ze/na struktury, n-tice, `Result`, funkce a na `void`.
- Přetypování **vždy uspěje**; ztrátové převody se chovají jako `as` v Rustu:
  - celé → celé číslo ponechá dolní bity (přeteče dokola): `(u8)` z proměnné s hodnotou 300 dá `44`, `(u32)-1` dá `4294967295`, `(i8)(u8)200` dá `-56`; rozšíření hodnotu zachová;
  - desetinné → celé číslo zahodí desetinnou část (zaokrouhlí k nule) a **saturuje** na minimu/maximu typu: `(i32)-2.9` je `-2`, `(u8)1000.0` je `255`, `(u8)-3.5` je `0`; NaN dá `0`;
  - celé → desetinné dá nejbližší zobrazitelnou hodnotu; `f64` → `f32` zaokrouhlí na nejbližší `f32`.
- Literál hned za přetypováním dostane cílový typ, pokud to jde: `(i64)5000000000` je literál typu `i64`, `(f32)0.1` literál `f32`. Takový literál se musí vejít: `(u8)300` je chyba při překladu („literal `300` does not fit into `u8`“), stejně jako v C#.
- Míchání číselných typů v operátoru nebo přiřazení je dál chyba; hláška navrhne přetypování.
- Enumy bez dat se převádějí na celá čísla a zpět stejným zápisem: `(u8)status`, `(Status)n` (kapitola 9.4).

### 12.2 Formátování textu: `string::format`

`string::format(text, hodnoty...)` sestaví nový `String` jako `string.Format` v C# (Rustí `format!`): každý zástupný symbol `{n}` v textu se nahradí hodnotou číslo `n` za textem (počítáno od 0). Je to obyčejná knihovní funkce (`impl Format for string` z `std::heap`; trait `Format` je v prelude), variadická funkce s parametrem `const string` (§16.9, §5.2); stejně tak `print`, `println`, `eprint`, `eprintln` (`std::console`; poslední dvě píší na chybový výstup, jako v Rustu) a `out.format` (`impl WriteFormat for Writer` ze `std::fmt`). Kontrola textu je blok `const { }` v `std/fmt.fl` a hodnoty zapisuje obyčejný Flint; překladač dodává jen převod čísla na číslice a zápis na standardní výstup (`extern` funkce bez těla v `std::fmt`/`std::console`, použitelné jen v `unsafe`).

```
s := own string::format("{0} má {1} let. Ahoj, {0}!", jmeno, vek);
println("{0,-8}|{1,7:N0}|{2,8:F2}", it.name, it.count, it.price);   // print, panic a write berou stejné argumenty
```

- **Výstup: `print` a `println`** (jako Rustí `print!` / `println!`). **Vždy berou nejdřív formátovací text**: `println("{0}", x)` vypíše hodnotu a ukončí řádek, `print("{0}", x)` ji vypíše bez konce řádku, `println("")` jen ukončí řádek, `println("Ahoj")` vypíše pevný text. `println(x)` a `println()` jsou chyby překladu s nápovědou napsat `println("{0}", x)` / `println("")`. Výstup jednoho volání se nikdy nepromíchá s výstupem jiných vláken (zapisuje se pod zámkem standardního výstupu). Text se zapisuje tak, jak je: `\n` zůstane `\n` i na Windows, jako v Rustu. Modul `#![noStd]` `print`/`println` nemá.
- **Zástupný symbol** `{index[,šířka][:formát]}`. Jednu hodnotu lze použít vícekrát a v libovolném pořadí (`"{1}{0}{1}"`). `{{` a `}}` dávají znaky `{` a `}`.
- **Šířka** `{0,8}` doplní mezerami na 8 znaků, zarovnáno doprava; `{0,-8}` zarovnáno doleva. Delší text se nikdy neořízne.
- **Formát** (jen pro čísla; písmena jako v C#, číslo za písmenem je nepovinné):

| Formát | Pro | Význam | Příklad |
|--------|-----|--------|---------|
| `D`n | celá čísla | aspoň n číslic, zepředu nuly | `{0:D5}` z 42 → `00042` |
| `X`n / `x`n | celá čísla | šestnáctkově, velká/malá písmena, aspoň n číslic; záporná čísla ve dvojkovém doplňku svého typu | `{0:X}` z 255 → `FF`, z `i8` -1 → `FF` |
| `F`n | čísla | n desetinných míst (výchozí 2) | `{0:F2}` z 3.14159 → `3.14` |
| `N`n | čísla | jako `F`, s oddělovači tisíců `,` | `{0:N0}` z 1234567 → `1,234,567` |
| `E`n / `e`n | čísla | vědecký zápis, n desetinných míst (výchozí 6), exponent se znaménkem a 3 číslicemi | `{0:E2}` z 1234.5 → `1.23E+003` |
| `P`n | čísla | vynásobí 100, n desetinných míst (výchozí 2), pak ` %` | `{0:P1}` z 0.256 → `25.6 %` |
| `G` | čísla | stejný text jako `print` | |

- Bez formátu se hodnota ukáže přesně jako u `print`: čísla, `bool`, text, enumy, n-tice, pole, řezy a struktury s `Printable`. Funkce a `Result` formátovat nelze (chyba při překladu, stejně jako u `print`).
- **`{0:?}`** vypíše hodnotu pro programátora tak, jak říká její trait **`Debug`** (`std::fmt::Debug`, jako Rustí `{:?}`): text v uvozovkách s escapy (`"a\"b"`, `'\n'`), `2.0` u desetinného čísla bez zlomku, `Some("x")`, `Ok(())`, `[1, 2]`, `{"k": 1}`. Typ ho dostane přes `#[derive(Debug)]` (§16.10) nebo `impl Debug for T { void fn debug(this, mut Writer out) { ... } }`. Vestavěné typy a typy ze std ho mají. Funguje i šířka (`{0,10:?}`). `{0}` potřebuje `Printable` a `{0:?}` potřebuje `Debug`, kontroluje se to u každé hodnoty při překladu. Půjčka vlastní `Debug` nemá (`impl` pro `&T` zatím neexistuje): pište `*r`. `panic` `{0:?}` (zatím) nezná.
- Nejméně číslic s exponentem, jako `{:e}` v Rustu: `x.toExpString()` (trait `ToExpString` z `std::heap` pro `f32`/`f64`) dá `1.8446744073709552e19`, `1.5e-7`, `1e0`; obyčejný Flint nad `toString()`.
- `F`/`N`/`P` zaokrouhlují polovinu od nuly jako .NET (`{0:F2}` z 0.125 → `0.13`); desetinná tečka je vždy `.` a oddělovač `,` (nezávisle na jazyku systému, jako invariantní kultura v C#). NaN a nekonečna dají `NaN`, `Infinity`, `-Infinity`.
- **Text musí být známý při překladu** (jako u Rustího `format!`): literál, `const` nebo `const` parametr volající funkce (`void fn log(const string fmt, i32 x) { println(fmt, x); }`, kontroluje se pro každé volání `log`). Text v proměnné je chyba překladu s nápovědou; vypsat ho jde přes `println("{0}", text)`.
- **Kontrola při překladu**: rozbitý zástupný symbol (`{0`, osamělá `}`, `{x}`), neznámý formát, číslo symbolu bez hodnoty a hodnota, kterou žádný symbol nepoužije, jsou chyby překladu u volání („a check of `println` that runs when compiling fails: ...“). Formát, který nesedí k typu hodnoty (`D`/`X` na desetinné číslo, jakýkoli formát na `string`/`bool`), se najde **až za běhu** (panic), protože kontrola se ptá jen na traity `Printable` a `Debug`.
- Výsledek je nový `String`, uchovává se tedy s `own` (jako `x.toString()`); hodnoty se jen čtou. `println(text, hodnoty...)`, `panic(text, hodnoty...)` a `out.format(text, hodnoty...)` (§16.7) formátují stejně, ale `String` nevytvářejí, takže fungují i s `--no-heap`.
- `panic(text, hodnoty...)` je zatím vestavěný v překladači (knihovní `panic` potřebuje typ výsledku „nikdy se nevrátí“, který ve Flintu zatím není).
- **`#[trackCaller]`** před funkcí nebo metodou (v Rustu `#[track_caller]`): když se program zastaví uvnitř ní (`panic`, špatný index, přetečení...), zpráva ukáže místo, které ji **zavolalo**, ne řádek uvnitř. Přes více takových funkcí je to první volající bez atributu. U metody traitu platí pro každý `impl`. Funkce použitá jako hodnota hlásí své vlastní místo, jako v Rustu.

```
#[trackCaller]
i32 fn half(i32 x) {
    if (x % 2 != 0) { panic("{0} is odd", x); }     // chyba ukáže řádek s `half(3)`
    return x / 2;
}
```
- Zatím nepodporováno: vlastní formáty jako `"0.00"` nebo `"#,##0"`, `C` (měna), `R`, `G` s číslem, výstup podle jazyka systému a interpolace řetězců `$"..."`.

---

## 13. Příkazy a řízení toku

- Každý příkaz končí `;`. Bloky jsou ve `{ }`.
- Blok může stát i samostatně jako příkaz: `{ ... }`. Jeho proměnné existují jen uvnitř a uklidí se (spustí se jejich `Drop`) na jeho `}`, i při odchodu přes `return`, `break` nebo `continue`. Hodí se k dřívějšímu ukončení hodnoty, třeba k odemčení `Mutex` (§17.8):

```
{
    mut g := own COUNT.lock().unwrap();
    *g += 1;
}                  // tady g končí: odemčeno
```
- `using (deklarace) { ... }` je tentýž blok, jen má proměnnou v hlavičce, což se lépe čte. Hlavička je jedna deklarace jako u lokální proměnné (`mut g := own DATA.lock().unwrap()`, `f := own File::open(...)`, `mut p := mut player`, `P t = ...`); proměnná existuje jen uvnitř a končí na `}` (vlastněná hodnota se uklidí, výpůjčka skončí). Uvnitř jde psát členy té proměnné s tečkou na začátku: `.x = 10;`, `.hp++;`, `.heal(5);`, `println("{0}", .sum());`. Tečka je povinná (samotné `x` je dál lokální proměnná, na rozdíl od `with` v Pascalu/JavaScriptu) a znamená vždy nejvnitřnější `using`; vnější se dosáhnou jménem. `using` bez jména (`using (DATA.lock())`) nebo `.` na začátku mimo `using` je chyba překladu.

```
using (mut d := own DATA.lock().unwrap()) {   // zamčeno do }
    .push(x);
}
using (mut p := mut player) {        // jen zkratka, nic se neuklízí
    .x = 10;
    .y = 20;
    .heal(5);
}
```
- `if`, `while`, `do ... while` a `for` vyžadují vždy **obojí**: `( )` kolem podmínky (hlavičky) **i** `{ }` kolem těla. Podmínka musí být `bool`.

```
if (x > 0) {
    ...
} else if (x == 0) {
    ...
} else {
    ...
}

while (i < 10) {
    i++;
}
```

### 13.1 Cykly

Cykly fungují jako v C#:

```
while (n > 0) {              // podmínka se ověří před každým kolem
    n--;
}

do {                         // tělo proběhne aspoň jednou; pozor na `;`
    tries++;
} while (tries < 3);

for (mut i := 0; i < 10; i++) {
    if (i % 2 == 0) {
        continue;            // zbytek kola se přeskočí, `i++` se ale provede
    }
    if (i > 7) {
        break;               // opustí nejvnitřnější cyklus
    }
    println("{0}", i);
}

for (mut lo := 0, mut hi := 9; lo < hi; lo++, hi--) { ... }   // víc částí přes `,`
for (i = 0; i < n; i++) { ... }                               // existující `mut` proměnná
for (;;) { ... }                                              // nekonečný, do `break` / `return`
```

- `for (začátek; podmínka; krok)`: `začátek` se provede jednou, `podmínka` před každým kolem, `krok` po každém kole (i po `continue`). Každá část může být prázdná; prázdná podmínka znamená `true`.
- `začátek` obsahuje deklarace (`mut i := 0`, `mut i32 i = 0`) nebo přiřazení; `začátek` i `krok` jich mohou mít víc, oddělených `,`. `krok` obsahuje přiřazení, `x += v`, `i++` nebo volání.
- Proměnná deklarovaná v `začátku` existuje **jen v cyklu**, další cyklus tak může znovu deklarovat `i`.
- Proměnné jsou i tady standardně neměnné: proměnná cyklu, která se mění, se píše `mut i := 0`. Bez `mut` to kompilátor řekne a ukáže opravu.
- `break;` opustí nejvnitřnější cyklus, `continue;` pokračuje jeho dalším kolem. Mimo cyklus (i uvnitř lambdy, která je v cyklu) jsou chybou. Návěští (`break outer`) nejsou podporována.
- `while (true)` a `for (;;)` bez `break` samy nikdy neskončí: funkce, která musí vrátit hodnotu, může skončit takovým cyklem (vrací se zevnitř).
- Vlastnictví a výpůjčky platí přes kola:
  - Předání hodnoty přes `own` uvnitř cyklu je chyba, pokud cyklus hned potom jistě neskončí (`take(own name); break;`), protože další kolo by ji použilo znovu. Po cyklu se hodnota bere jako možná předaná.
  - Výpůjčka držená proměnnou deklarovanou v těle (nebo v hlavičce `for`) končí s kolem (resp. s cyklem); cyklus nikdy neopustí.
  - Výpůjčka uložená ve vnější proměnné zůstává aktivní i v dalším kole a kontrola cyklus prověří, jako by proběhl znovu.
- `foreach` prochází pole, slicy a rozsahy (§13.2).

### 13.2 `foreach`

```
foreach (x in a) { total += x; }          // pole nebo slice: x je každý prvek
foreach (mut x in a) { x *= 2; }          // x mění přímo prvek (a musí být `mut`)
foreach (p in team[1..$]) { println("{0}", p.name); }
foreach (i in 1..10) { ... }              // čísla 1 až 10
foreach (i in 0..<a.len) { ... }       // 0 až a.len - 1
foreach (x in list) { ... }               // struktura se `Sliceable`, např. `List<T, N>`
foreach (c in colors) { ... }             // struktura s `Iterable`, např. `Set<E>`
foreach (e in fs::readDir(".").unwrap()) { ... }   // `Iterator`
foreach (x in mut it) { ... }             // `Iterator` v proměnné, vypůjčený
```

- `foreach` prochází pole, slicy, rozsahy a hodnoty, jejichž typ má trait `Sliceable` (jeho `slice()`, i s `mut`), `Iterable` (to, co vrátí jeho `iter()`, jen pro čtení) nebo `Iterator` – §16.7.
- **Iterátory (jako v Rustu).** Hodnota s `Iterator` dává své položky jednu po druhé: `foreach (x in it)` je totéž co `{ mut __it := own it; while (true) { match (__it.next()) { Some(x) => { ... } None => { break; } } } }`. Iterátor se převezme (`own`; nová hodnota, např. volání, nepotřebuje nic), nebo vypůjčí přes `foreach (x in mut it)`, takže po `break` může pokračovat. `Iterable::iter()` smí vracet i iterátor (jako Rustí `IntoIterator`). `foreach (mut x in it)` je chyba (iterátor dává hodnoty, ne místa).

- Prvky kopírovacích typů se do `x` kopírují (vezmou se na začátku cyklu); ostatní prvky se půjčí ke čtení. `foreach (mut x in a)` půjčí každý prvek k měnění: `x = v`, `x += v`, `x.pole = v` mění pole.
- Pole je vypůjčené, dokud se `x` používá, jako u každé výpůjčky: změnit `a` uvnitř těla je chyba až do posledního použití `x` v daném kole.
- U `foreach (i in lo..hi)` jsou oba konce celá čísla stejného typu, spočítají se jednou; `i` nejde měnit. Když je `hi < lo`, tělo neproběhne.
- `break` a `continue` fungují jako u ostatních cyklů.

---

## 14. Výrazy a operátory

### 14.1 Priorita (od nejvyšší)

| Operátory | Poznámka |
|-----------|----------|
| `f(x)`, `.`, `t.0`, `a[i]`, `a[lo..hi]`, `x++`, `x--` | volání, pole, prvky n-tice, postfix, indexy, slicy |
| `-x`, `!x`, `(T)x`, `++x`, `--x`, `mut x`, `own x`, `try x`, `&x`, `&mut x`, `*p`, `(*mut u32)a` | prefix (`(T)x` je přetypování, §12.1; ukazatele §15) |
| `* / %` | |
| `+ -` | `+` spojuje i texty (výsledek je nový `String`) |
| `<< >>` | posuny (§14.5) |
| `&` | bitový AND |
| `^` | bitový XOR |
| `\|` | bitový OR |
| `< > <= >=` | čísla a řetězce |
| `== !=` | ne pro funkce a struktury |
| `&&` | zkrácené vyhodnocení |
| `\|\|` | zkrácené vyhodnocení |
| `c ? a : b` | nejnižší, asociativní zprava |

`mut x` a `own x` (i `own f(...)`, `mut f(...)`) jsou dovolené jen tam, kde se hodnota předává nebo ukládá (argumenty, pravá strana `:=` / `=`, pole struktury; ne za `return`).

### 14.2 Ternární operátor

`x := a > 5 ? 1 : 0;` – podmínka musí být `bool`, obě větve musí mít stejný typ a vyhodnotí se jen vybraná větev.

### 14.3 Složené přiřazení a `++` / `--`

```
total += 5;   p.x -= 1;   text += "!";
a := i++;     // vrátí starou hodnotu
b := ++i;     // vrátí novou hodnotu
```

- `x op= v` znamená `x = x op v`.
- `++` / `--` fungují na celočíselných místech (`i`, `p.x`), která jde měnit, včetně parametrů `mut` (`x++` změní proměnnou volajícího).

### 14.4 Vyhodnocování a chyby za běhu

- Výrazy se vyhodnocují **zleva doprava**: `i++ + i` s `i = 7` dá `15`.
- Index nebo slice mimo pole zastaví program s chybovou hláškou (§4.4).
- Přetečení celého čísla a dělení nulou zastaví program s chybovou hláškou. **[OTEVŘENÉ]** zda má release build místo toho přetáčet.
- **Počítání, které se nezastaví** (metody jako v Rustu, pro všechny celočíselné typy, zapsané jako traity ve `std::core`; vlastní typ je může mít taky). `+`, `-`, `*` se jimi nemění:

| Metody | Když se výsledek nevejde | Traity |
|---|---|---|
| `wrappingAdd(b)`, `wrappingSub(b)`, `wrappingMul(b)` | přetočí se: 200 + 100 jako `u8` je 44 | `WrappingAdd`… |
| `checkedAdd(b)`, `checkedSub(b)`, `checkedMul(b)` → `Option` | `None` | `CheckedAdd`… |
| `saturatingAdd(b)`, `saturatingSub(b)`, `saturatingMul(b)` | zůstane na nejmenší / největší hodnotě typu | `SaturatingAdd`… |
| `overflowingAdd(b)`, `overflowingSub(b)`, `overflowingMul(b)` → `(T, bool)` | přetočená hodnota a `true` | `OverflowingAdd`… |

  Jsou to `const fn`, takže fungují i v hodnotách `const` a `static`: `const u8 TOP = LIMIT.saturatingAdd(10);`. Takto smí označit své metody každý `impl` traitu (`impl Twice for i32 { const i32 fn twice(this) { ... } }`); v `const fn` se pak dají volat na hodnotě, jejíž typ je známý, ne přes typový parametr. (Rozdíl od Rustu: tam metoda traitu zatím `const` být nemůže a tyhle jsou metodami přímo na číslech.)
- `panic("zpráva")` záměrně zastaví program (ve vlákně jen to vlákno, §17.9) s `panic: zpráva` (návratový kód 1); s více argumenty se zpráva formátuje jako u `print` (`panic("špatný index {0}", i)`), jako Rustí `panic!`. Je pro situace, které jsou chybou v programu (index, který nemůže být správně), ne pro očekávané chyby – ty jsou `Result`. Kód za `panic` se neprovede, takže funkce jím může skončit místo `return`. `.unwrap()` a `.expect("zpráva")` na `Result` nebo `Option` (§11) zpanikaří, když hodnota chybí.
- **Panika po sobě uklidí** (jako unwinding v Rustu). Panika je každá chyba za běhu (špatný index, přetečení, `unwrap()`...). Opouští jednu funkci za druhou a uklízí, co vlastní (proběhne `Drop`, i u hotových částí hodnoty, která se právě vytvářela), potom skončí vlákno; v `main` skončí program s návratovým kódem 1. Druhá panika, která při tomto úklidu opustí metodu `drop`, ukončí hned celý program, stejně jako panika, která by opustila funkci `extern "C"` napsanou ve Flintu. Programy s `#![noStd]` neuklízejí: tam se zavolá `#[panicHandler]` (§18.5).
- **`std::panic`**: `panic::catchUnwind(f)` zavolá closure `f` a vrátí `Result<T, PanicError>`: `Ok` s jejím výsledkem, nebo `Err`, když zpanikařila; `e.message()` je text paniky. Zpráva se i tak vypíše na chybový výstup. Jako v Rustu to není pro očekávané chyby, ale pro místa, která musí běžet dál (server, který vyřizuje mnoho požadavků). Rozdíl od Rustu: trait `UnwindSafe` není; closure smí měnit proměnné kolem sebe a po panice mohou zůstat změněné jen napůl.

```
use std::panic;

r := own panic::catchUnwind(i32 fn() => parse(text));
match (r) {
    Ok(n) => { println("{0}", n); }
    Err(e) => { println("nepovedlo se: {0}", e.message()); }
}
```

- **`assert`, `assertEq`, `assertNe`** (v Rustu `assert!`, `assert_eq!`, `assert_ne!`) zpanikaří, když neplatí, co mají ověřit, a ukážou místo volání. Jsou vidět všude bez `use`, i v `#![noStd]` modulu:

```
assert(hp > 0);                          // panic: assertion failed
assert(hp > 0, "hp je", hp);             // panic: hp je -5
assertEq(damage(3), 12);                 // ukáže obě hodnoty: left a right
assertEq(damage(3), 12, "kolo", n);      // a k tomu text
assertNe(id, 0);
```

  Hodnoty za podmínkou jsou zpráva: vypíšou se za sebou s mezerou (bez `{0}`; rozdíl od Rustu, kde je `assert!` makro s formátovacím textem). Jsou to obyčejné variadické funkce s `#[trackCaller]` ve `std/core.fl`, takže si takovou může napsat každý. Porovnávané typy potřebují `Equatable` a `Debug` (stačí `#[derive(Equatable, Debug)]`, v Rustu `PartialEq` a `Debug`) a ukážou se jako `{0:?}`, text tedy v uvozovkách. `Result` se zatím porovnat nedá (použij `match`); u půjčky `&T` se píše `*a`.
- Hodnota, která typ sama nemá, ho v takové funkci dostane z podmínky `where T : Equatable<U>`: `assertEq(s.len(), 3)` bere `3` jako `usize`, `assertEq(o, None)` zná typ `None`, `assertEq(list, [1, 2])` půjčí pole jako slice. Platí to pro každou generickou funkci s traitem, který má typový parametr, ne jen pro `assertEq`.

### 14.5 Bitové operátory

| Operátor | Význam |
|---|---|
| `a & b`, `a \| b`, `a ^ b` | AND, OR, XOR celých čísel stejného typu; i na `bool` (vyhodnotí se obě strany, na rozdíl od `&&` / `\|\|`) |
| `!a` | u celého čísla převrátí všechny bity, u `bool` je to logické ne (jako v Rustu; `~` Flint nemá) |
| `a << n`, `a >> n` | posun o `n` míst; `n` může být libovolný celočíselný typ, výsledek má typ `a`. `>>` čísla se znaménkem znaménko zachová (aritmetický posun), bez znaménka doplní nuly. Vysunuté bity se ztratí. `n` mimo `0` až počet bitů − 1 zastaví program (jako Rust) |
| `&=`, `\|=`, `^=`, `<<=`, `>>=` | složené přiřazení, jako `+=` |

Jako v Rustu (a na rozdíl od C, C#, Javy) mají bitové operátory vyšší prioritu než porovnání: `x & 1 == 0` znamená `(x & 1) == 0`. `<<` / `>>` jsou dva `<` / `>` napsané těsně za sebou, takže `List<List<i32>>` dál uzavře dva seznamy typových argumentů. Čísla jde psát `0xFF`, `0b1010`, `0o17`. U jiných typů jdou složené tvary přes traity `BitAndAssign`, `BitOrAssign`, `BitXorAssign`, `ShlAssign`, `ShrAssign` (§16.7); `Atomic` má první tři (`FLAGS |= 4` je jedna atomická operace).

---

## 15. Ukazatele a `unsafe`

Ukazatel drží adresu hodnoty. Je určený pro nízkoúrovňový kód (buffery, registry hardwaru, později volání C), ne pro běžné sdílení – na to jsou výpůjčky (kapitola 7). **Ukazatele nejsou výpůjčky**: kontrola výpůjček je nesleduje, takže kompilátor nemůže ověřit, že ukazatel pořád ukazuje na živou hodnotu. Proto je čtení a zápis přes ukazatel dovolený jen uvnitř `unsafe { ... }`.

```
mut x := 5;
*const i32 r = &x;         // adresa, jen pro čtení – dovoleno kdekoli
*mut i32 w = &mut x;       // adresa, přes kterou jde zapisovat (x musí být `mut`)
unsafe {
    *w = 10;               // zápis přes ukazatel
    println("{0}", *r);             // čtení přes ukazatel: 10
}
```

### 15.1 Typy a adresy

- Typ ukazatele se píše **před** typ, na který ukazuje, a **čte se zleva doprava**, jako v Rustu, Go nebo Zigu: `*const T` je ukazatel, přes který se data jen čtou, `*mut T` ukazatel, přes který jde i zapisovat. `*` a `const` / `mut` za ní patří k sobě a píšou se bez mezery.
- Typ se píše **všude stejně**: u proměnné, parametru, návratového typu, pole struktury, prvku pole, typového argumentu i přetypování.
- To, jestli se smí změnit (přesměrovat) samotný ukazatel, není součást typu. Říká to `mut` před deklarací, jako u každé jiné proměnné: `mut *const i32 p`. Bez něj proměnnou přesměrovat nejde a nic dalšího se nepíše; její hodnota nemusí být známá při překladu (`*const i32 p = f();`).
- `const`, které stojí samostatně, je vždy klíčové slovo konstanty nebo `const fn` (§5.3): `const *const u8 P = ...;` je konstanta typu `*const u8`, `const *const T fn null<T>()` je `const fn`, která vrací `*const T`.
- Příklady: `*const i32`, `*mut u8`, `*mut *const i32` (ukazatel na proměnnou s ukazatelem), `*const i32[4]` (ukazatel na pole: `*` platí na všechno napravo od ní), `(*mut i32)[4]` (pole 4 ukazatelů – závorky jsou nutné).
- Pro programátora v Rustu: `let mut pp: *mut *mut i32` je `mut *mut *mut i32 pp`. Pro programátora v C: `const int *const p` je `*const i32 p`, čteno opačným směrem.
- Kde se čeká ukazatel (`*const i32 p = &x;`, parametr, pole struktury, přetypování `(*mut T)&mut x`), `&x` získá adresu proměnné, pole struktury nebo prvku pole. Všude jinde vytvoří výpůjčku (§7.5); `&raw const x` / `&raw mut x` dá vždy ukazatel (§15.8). Příklady: `&x`, `&p.pos`, `&a[i]`, `&m[1][0]`, `&s[0]` (prvek slicu). Získat adresu je **bezpečné** a jde to kdekoli.
- Získat adresu znamená proměnnou použít, takže to musí respektovat platné výpůjčky jako v Rustu: `&x` je chyba, dokud je `x` půjčené pro změnu, `&mut x`, dokud je `x` půjčené jakkoli, pokud se ta výpůjčka ještě později použije. Různá pole struktury se nepotkají (§7.7); prvek se počítá jako kterýkoli prvek svého pole. Samotný ukazatel se po vytvoření nesleduje: `p := &raw mut x; m := mut x;` projde.
- Adresa na rozdíl od výpůjčky (§7.5) potřebuje něco uloženého v proměnné: s ukazatelem vlevo nebo s `&raw` `&f()` nebo `&(1 + 2)` je chyba při kompilaci („nejdřív hodnotu ulož do proměnné“). `const` adresu nemá.
- Ukazatel je jednoduchá hodnota: kopíruje se (`q := p`), jde ho uložit do proměnných, polí struktur, polí a n-tic, porovnat pomocí `==` / `!=`, ale ne vypsat.
- `null` neexistuje. Proměnná s ukazatelem potřebuje počáteční hodnotu jako každá proměnná; ukazatel, který může chybět, je `Option<*mut u8>` (§11.1).
- Staré zápisy jsou chyby při kompilaci, jejichž nápověda ukáže nový tvar: kvalifikátor před `*` (`const* mut i32 p`, `mut* mut i32 p`), mezera za `*` (`* const i32`) a `*` za typem (`i32*`, `i32* mut`, `mut u8* p`). Chybou je i typ ukazatele bez `const` / `mut` za `*`.

### 15.2 Co se smí měnit: `mut` vpředu a `*mut`

| Deklarace | Zápis `*p = ...` | Přesměrování `p = ...` |
|-----------|------------------|------------------------|
| `*const i32 p = &x;` | ne | ne |
| `mut *const i32 p = &x;` | ne | ano |
| `*mut i32 p = &mut x;` | ano | ne |
| `mut *mut i32 p = &mut x;` | ano | ano |

- `mut` vpředu znamená totéž co u každé jiné proměnné (`mut i32 x`); `const` / `mut` za `*` mluví o datech.
- **Rozhoduje typ.** `*const i32 p = &mut x;` je ukazatel jen pro čtení (ukazatel pro zápis jde vždy použít tam, kde se čeká ukazatel pro čtení). `*mut i32 q = &x;` je chyba: `&x` jen čte („tento ukazatel je jen pro čtení, ale tady se přes něj musí zapisovat“).
- Bez typu je `p := &x;` výpůjčka `&i32` (§7.5). Ukazatel bez napsaného typu je `p := &raw const x;` (`*const i32`) nebo `mut q := &raw mut x;` (`mut *mut i32`). Výpůjčka se změní na ukazatel tam, kde se čeká: `*const i32 p = r;`.
- `&mut x` potřebuje proměnnou, kterou jde měnit (lokální `mut`, globální `mut`, parametr `mut`, výpůjčku `mut`).
- Úrovně musí přesně sedět: proměnnou `mut *const u8` nejde předat tam, kde se čeká `*mut *mut u8`, jinak by šlo z ukazatele pro čtení udělat ukazatel pro zápis. Práva smí ubrat jen vnější úroveň (`*mut i32` tam, kde se čeká `*const i32`).

Parametry, pole struktur a návratové typy používají stejné typy:

```
void fn fill(*mut u8 buf, i32 n, u8 v) { ... }    // zapisuje data
i32 fn sum(*const i32 values, i32 n) { ... }      // jen čte
usize fn len(mut *const u8 p) { ... p++; ... }    // posouvá vlastní kopii
void fn take(&mut *mut u8 out) { *out = ...; }    // změní ukazatel volajícího
struct Buffer { *mut u8 data; i32 length; }
*mut u8 fn first(mut u8[] s) { return &mut s[0]; }
```

- Ukazatel se předává tak, jak je: `fill(&mut data[0], 4, 7);`. Předat `&data[0]` do `*mut u8 buf` je chyba; předat `&mut x` do `*const i32 p` jen pro čtení je v pořádku.
- **Parametr bez `mut` nejde přesměrovat** (`buf = buf + 1;` i `buf++` jsou chyby), jako žádný jiný parametr.
- **`mut` před ukazatelem v parametru** (`mut *const u8 p`) patří proměnné té funkce, jako v Rustu (`mut p: *const u8`): `p++` a `p = ...` posouvá vlastní kopii funkce a volající z toho nic nevidí. Volá se stejně jako bez `mut`: `len(p)`. Totéž platí před výpůjčkou (`mut &Player best`).
- **Kdo má změnit ukazatel volajícího**, půjčí si ho: `&mut *mut u8 out`, volá se `take(&mut slot)` a `*out = ...` změní `slot`.
- Uložit tam adresu lokální proměnné funkce (`*out = &mut x;`) je chyba při kompilaci: volající by dostal adresu proměnné, která po návratu z funkce už neexistuje.
- `own` před typem ukazatele je chyba (ukazatel nikdy nevlastní to, na co ukazuje) a stejně tak `mut` před vráceným ukazatelem (je to kopie) nebo před polem struktury.
- Jestli jde pole struktury nebo prvek přesměrovat, určuje jako v Rustu proměnná, která je drží: `mut s := S { p = &a }; s.p = &b;` (chyba, když `s` není `mut`), `mut (*const i32)[2] ps = ...; ps[1] = &b;`.

### 15.3 Práce s ukazateli: `*` a `unsafe`

- `*p` přečte hodnotu, `*p = v;` ji zapíše, dále `*p += 1;`, `(*p)++`, `++(*p)`.
- Pole struktur a prvky přes ukazatel: `(*p).x`, `(*p).x = 5;`, `(*row)[2]`, `(*p).len`; metody: `(*p).sum()`, `(*p).bump()` (metoda s `mut this` potřebuje ukazatel pro zápis).
- `*` mimo `unsafe { ... }` je chyba při kompilaci. `unsafe` je potřeba i pro každé čtení a změnu `static mut` (§5.3). Blok `unsafe` je obyčejný blok (s vlastními proměnnými) a může být uvnitř jakéhokoli příkazu.
- Hodnotu přesouvacího typu za ukazatelem (`String`, obyčejnou strukturu) jde číst tam, kde se použije (`println("{0}", *p)`, `(*p).name.len()`), ale ne předat (`t := own *p;` je chyba, `t := own (*p).copy();` udělá vlastní kopii). **Půjčit ji jde jen uvnitř `unsafe`** (`t := *p;`, `return (*this.inner).name;`, `return (*(*mut M)this.m).value;`), jako referenci vyrobenou z ukazatele v Rustu: výpůjčka se počítá jako výpůjčka proměnné, ze které ukazatel pochází (`p`, nebo `this` v `(*this.inner).name`), takže ji metoda smí vrátit jako výpůjčku `this`. Kompilátor nemůže ověřit, že ukazatel ještě platí; to slibuje `unsafe`.
- **Slice z ukazatele**: `p[a..<b]` (i `p[a..b]`) v `unsafe` dá hodnoty od `a` jako `T[]` (`mut p[a..<b]` jako `mut T[]`), jako `slice::from_raw_parts` v Rustu. Kolik hodnot tam je, nikdo nekontroluje.
- **Jak dlouho taková výpůjčka žije.** Bez lifetime v hlavičce funkce je to výpůjčka proměnné, ze které ukazatel pochází (`return this.data[0..<this.n];` půjčuje `this`). S lifetime napsaným v hlavičce (`&'static u8[] fn rom()`, `&'a T[] fn f(&'a List<T> list, *const T p)`) platí ten a za jeho pravdivost ručí autor, jako v Rustu. Když není proměnná, ze které by se půjčovalo, musí být lifetime napsaný.
- **`unsafe fn`** (i metody, `unsafe` metody traitů a funkce `unsafe extern "C"` s tělem): funkce, která po volajícím chce něco, co překladač neumí ověřit. Volat ji jde jen uvnitř `unsafe { }`. Její tělo je obyčejný kód: co je v něm nebezpečné, potřebuje vlastní `unsafe { }` (jako Rust 2024). Jako hodnotu ji použít nejde. `impl` smí být `unsafe` jen tam, kde je `unsafe` trait.
- `*x` na něčem, co není ukazatel, je chyba („vypůjčená hodnota se používá přímo“), kromě typu s `impl Deref` (`Box`, strážce `Mutex`): tam je `*b` bezpečné a `unsafe` nepotřebuje (§16.7).

### 15.4 Aritmetika ukazatelů

- `p + n` a `p - n` (n libovolného celočíselného typu) ukazují o n **prvků** dál nebo zpět; `p++`, `p--`, `p += n` fungují na proměnné s ukazatelem deklarované s `mut` vpředu (`mut *mut u8 p = ...`, `mut p := ...`). Druh (pro čtení / pro zápis) zůstává.
- `n + p`, `p - q` (vzdálenost dvou ukazatelů) a `<` / `>` na ukazatelích (zatím) nejsou.

### 15.5 Pevné adresy

`(*const u32)0x40021000` udělá z celočíselné adresy ukazatel (pro registry hardwaru). `(*const u32)addr` je jen pro čtení, `(*mut u32)addr` pro zápis.

```
const *mut u32 GPIOA_ODR = (*mut u32)0x4001080C;   // globální proměnná s adresou registru
```

### 15.5a Přetypování ukazatelů

Jako rustové `as` jde ukazatel přetypovat na jiný typ ukazatele a na číslo:

```
mut u32 x = 0x01020304;
*const u32 p = &x;
*const u8 b = (*const u8)p;         // stejná adresa, čtená po bajtech
usize a = (usize)p;                  // adresa jako číslo
v := (*mut void)&mut x;             // např. pro kód v C, který bere `void*`
unsafe {
    println("{0}", *b);                       // 4 na little-endian stroji
    *mut u32 m = (*mut u32)p;       // const -> mut: jen uvnitř `unsafe`
}
```

- `(*const T)p`, `(*mut T)p` – jiný typ, na který se ukazuje (jakýkoli, i `void`); adresa zůstává. Čtení přes něj je jako vždy v `unsafe`; číst hodnotu jako jiný typ, než jaký je uložený, je odpovědnost programátora (jako v Rustu).
- Ubrat práva (`mut` → `const`) jde vždy. **Přidat `mut` na kterékoli úrovni** (`(*mut i32)p` z `*const i32`, `(*const *mut i32)pp`) udělá z dat jen pro čtení data pro zápis, proto je to dovolené **jen uvnitř `unsafe`** (Rust to dovolí kdekoli) a **jen pro data uvnitř typu s `InnerMut`** (§16.7): ukazatel vznikl z místa, které prochází takovou hodnotou (`(*mut T)&this.value` v metodě toho typu, `(*mut M)this.mutex`, kde ho má `M`), nebo na takovou hodnotu ukazuje. Jiná data jen pro čtení se nikdy nestanou zapisovatelnými, ani v `unsafe` (v Rustu je zápis do nich nedefinované chování). Mimo `unsafe` a pro jiná data je to chyba s nápovědou.
- `(usize)p` (jakýkoli celočíselný typ) dá adresu; s menším typem se ořízne jako jiná přetypování celých čísel. Celé číslo se stane ukazatelem jako v 15.5. Ukazatel nejde přetypovat na desetinné číslo ani `bool`.
- V interpretu (nemá skutečnou paměť): přetypovaný ukazatel jde uložit, porovnat a přetypovat zpět na skutečný typ; čtení čísla (nebo `char`, `bool`) jako jiného stejně velkého dá stejné bity jako v kompilovaném programu (`*(*const char)&n`; neplatný `char` nebo `bool` zastaví program chybou za běhu), čtení jiných hodnot nebo posun jako jiný typ a `(usize)` ukazatele na proměnnou zastaví program chybou za běhu (v kompilovaném programu fungují). Ukazatele vyrobené z čísel si číslo drží.

### 15.6 Omezení interpretu

Interpret nemá skutečnou paměť, takže si ukazatel pamatuje proměnnou a místo v ní. To funguje pro adresy proměnných, polí struktur a prvků pole, včetně aritmetiky uvnitř jednoho pole. Následující případy zastaví program **chybou za běhu** (v kompilovaném programu by šlo o nedefinované chování):

- použití ukazatele na proměnnou, která už neexistuje (funkce skončila, blok skončil) – „visící ukazatel“;
- posun ukazatele mimo jeho pole (`*(p + 3)` na poli o 3 prvcích) nebo jakýkoli posun ukazatele na samostatnou proměnnou (`*(&raw const x + 1)`);
- použití pevné adresy s `*` (`(*const u32)0x40021000` jde uložit, posunout a porovnat, ale ne číst ani zapisovat);
- čtení místa, ve kterém není hodnota (`MaybeUninit`, §15.7), a čtení pole unionu jako jiného typu kromě stejně velkých čísel (§9.6).

### 15.7 Místo bez hodnot: `MaybeUninit`

Kolekce jako `List<T, N>` (§17.6) potřebují místo pro hodnoty dřív, než je mají. `MaybeUninit<T>` ze `std::mem` je takové místo, `ManuallyDrop<T>` je hodnota, která se sama neuklidí. Obojí je obyčejný Flint složený z `union` (§9.6) a traitu `NoDrop` (§16.7), jako v Rustu:

```
use std::mem::MaybeUninit;
use std::ptr;

mut slot := own MaybeUninit<String>::uninit();   // prázdné
slot.write(own String::from("Jan"));
unsafe { name := own slot.assumeInit(); }        // ručíš za to, že tam hodnota je

struct Stack<T, usize N> { MaybeUninit<T[N]> items; usize count; }   // místo pro N hodnot
impl<T, usize N> Stack<T, N> {
    void fn push(mut this, own T value) {
        if (this.count == N) { panic("full"); }
        unsafe { ptr::write((*mut T)this.items.mutPtr() + this.count, own value); }
        this.count++;
    }
}
impl<T, usize N> Drop for Stack<T, N> {
    void fn drop(mut this) { unsafe { ptr::dropInPlace((*mut T)this.items.mutPtr(), this.count); } }
}
```

| `MaybeUninit<T>` | Význam |
|---|---|
| `uninit()`, `new(own v)` | prázdné místo (i ve `static`), místo s hodnotou |
| `slot.write(own v)` | dá tam hodnotu; starší se neuklidí |
| `slot.ptr()`, `slot.mutPtr()` | adresa místa; u `MaybeUninit<T[N]>` ukazuje `(*mut T)slot.mutPtr()` na první hodnotu |
| `slot.assumeInit()`, `assumeInitRef()`, `assumeInitMut()`, `assumeInitDrop()` | `unsafe`: vyjme hodnotu, půjčí ji, půjčí ji ke změně, uklidí ji |

| `ManuallyDrop<T>` | Význam |
|---|---|
| `ManuallyDrop::new(own v)` | hodnota, která se na konci neuklidí; používá se přímo (`m.name`, `*m`) |
| `ManuallyDrop::intoInner(own m)` | vrátí hodnotu, uklidí se jako obvykle |
| `ManuallyDrop::dropInner(mut m)` | `unsafe`: uklidí ji teď |

- Ani jeden svou hodnotu nikdy neuklidí sám; hlídá si to ten, kdo ho má (nahoře `Stack` pomocí `count`).
- Čtení místa bez hodnoty je nedefinované chování. Interpret se zastaví s „this place has no value yet“.
- `undefined` už v jazyce není a `own a[i]` je chyba i uvnitř `unsafe` (obojí v něm bylo do 2026-12): použij `MaybeUninit`, `ptr::read` nebo `mem::replace(mut a[i], own v)`. Slovo `undefined` zůstává vyhrazené, aby chyba mohla poradit.

---

### 15.8 `&raw const` / `&raw mut` a `#[packed]` struktury

`&raw const x` dá `*const T`, `&raw mut x` dá `*mut T`, jako v Rustu. Platí pro ně stejná pravidla o půjčení, počáteční hodnotě, předání a `mut` jako pro `&x` / `&mut x` (§15.1). Liší se ve čtyřech věcech:

- **Je to vždy ukazatel**, i když typ ukazatele napsaný není: `p := &raw mut x;`.
- **`static mut`**: `&raw mut C` jde napsat i mimo `unsafe` (jen se vezme adresa, nic se nečte). `&C` / `&mut C` je vždy chyba, i pro pole struktury a prvky.
- **Za ukazatelem**: `&raw const *p` nepotřebuje `unsafe`; `&raw const (*p).pole` ano.
- **Packed struktury**: jen `&raw` smí dát adresu pole, které nemusí být zarovnané.

`raw` není klíčové slovo: `&raw` je dál výpůjčka proměnné `raw`.

`#[packed]` před strukturou (v Rustu `#[repr(packed)]`) vynechá volná místa mezi poli, např. pro hlavičku souboru nebo síťového paketu:

```
#[packed]
copy struct Header { u8 kind; u32 size; }      // 5 bajtů, bez #[packed] 8

void fn main() {
    mut h := Header { kind = 1, size = 70000 };
    h.size += 1;                               // čtení a zápis hodnoty funguje přímo
    p := &raw mut h.size;                      // &mut h.size by byla chyba
    unsafe { p.writeUnaligned(p.readUnaligned() + 1); }
    println("{0}", h.size);                    // 70002
}
```

- Pole, jehož typ potřebuje zarovnání, nejde půjčit (`r := h.inner`, `mut h.size`, slice, metoda s `this` na struktuře) ani z něj vzít `&` / `&mut`: chyba při kompilaci. Pole s typy `u8`, `i8`, `bool`, jejich pole a jiné packed struktury zarovnání nepotřebují, takže u nich jde všechno.
- `p.readUnaligned()` / `p.writeUnaligned(v)` čte a zapisuje přes ukazatel s libovolnou adresou (v Rustu `read_unaligned` / `write_unaligned`), i do bufferu bajtů. Jen uvnitř `unsafe`, pro každý typ. Jako `ptr::read` / `ptr::write` jde o bitovou kopii, nic se neuklízí: u typu, který se nekopíruje (`s := own p.readUnaligned();`, `p.writeUnaligned(own s);`), smí být dál použita jen jedna z obou kopií. Obyčejné `*p` na nezarovnané adrese je nedefinované chování.
- Pole, které vlastní paměť, se před úklidem přesune na zarovnané místo, jako v Rustu.
- `#[packed]` jde spojit s `copy`, s typovými parametry i s `extern "C"` (`#[packed] extern "C" struct` = `packed` struktura v C).

### 15.9 `#[align(N)]`

`#[align(64)]` před strukturou nebo enumem (v Rustu `#[repr(align(64))]`): jeho hodnoty leží na adresách, které jsou násobkem 64, a to všude: v proměnných, polích, položkách struktur, statických proměnných i na haldě. `N` je mocnina dvou do 2^29. Zarovnání může jen zvětšit a velikost naroste na násobek `N`. Společně s `#[packed]`, nebo jako pole uvnitř `#[packed]` struktury, je to chyba. 32bitový ARM zatím nepodporuje `#[align(16)]` (chyba při `flint build`).

### 15.10 Paměť ručně: `std::alloc`

Z čeho jsou postavené kolekce ve `std::heap`; každý program si stejně může napsat vlastní. Všechno funguje i v interpretu, který navíc ohlásí paměť uvolněnou dvakrát, uvolněnou se špatným počtem nebo nikdy neuvolněnou.

| Funkce | Význam |
|---|---|
| `alloc::alloc<T>(count)` → `*mut T` | místo pro `count` hodnot, zatím bez hodnot; null (`p.isNull()`), když je halda plná |
| `alloc::realloc(p, oldCount, newCount)` → `*mut T` | víc nebo míň místa, hodnoty se přestěhují; null, když je halda plná, a `p` pak platí dál |
| `alloc::dealloc(p, count)` | vrátí paměť; hodnoty v ní se neuklidí |
| `ptr::read(p)`, `ptr::write(p, own v)` | hodnota z místa / na místo, bit po bitu (§18.2) |
| `ptr::copy(from, to, count)` | `count` hodnot bit po bitu; místa se smějí překrývat |
| `ptr::dropInPlace(p, count)` | uklidí `count` hodnot tam, kde leží |
| `mem::forget(own x)` | vzdá se hodnoty bez úklidu (bezpečná, bez `unsafe`) |

Všechny kromě `mem::forget` jsou `unsafe fn`. Velikost a zarovnání se berou z typu `T` (Rust předává `Layout`; `alloc<T>(n)` odpovídá `Layout::array::<T>(n)`). S `--no-heap` a `#![noStd]` `std::alloc` použít nejde.

```
use std::alloc;
use std::ptr;

struct Vec<T> { *mut T data; usize count; usize cap; }

impl<T> Vec<T> {
    own Vec<T> fn new() { return Vec { data = ptr::nullMut(), count = 0, cap = 0 }; }

    void fn push(mut this, own T value) {
        if (this.count == this.cap) {
            cap := this.cap == 0 ? 4 : this.cap * 2;
            unsafe {
                p := this.cap == 0 ? alloc::alloc<T>(cap) : alloc::realloc(this.data, this.cap, cap);
                if (p.isNull()) { panic("out of memory"); }
                this.data = p;
            }
            this.cap = cap;
        }
        unsafe { ptr::write(this.data + this.count, own value); }
        this.count += 1;
    }

    T[] fn all(this) { unsafe { return this.data[0..<this.count]; } }
}

impl<T> Drop for Vec<T> {
    void fn drop(mut this) {
        if (this.cap == 0) { return; }
        unsafe {
            ptr::dropInPlace(this.data, this.count);
            alloc::dealloc(this.data, this.cap);
        }
    }
}
```

## 16. Generika a traity

Generický kód se píše jednou pro mnoho typů. Flint se drží Rustu: generická funkce nebo struktura se **zkontroluje jednou, tam kde je napsaná**, a smí použít jen to, co dovolují její omezení; chyba v ní se ohlásí u definice, ne až u nějakého použití. Každé použití se chová, jako by kód byl **zkompilovaný zvlášť pro své typy** (monomorfizace): žádné zabalování, žádná skrytá halda, žádné kontroly typů za běhu. (Současný interpret procházející strom spouští jedno zkontrolované tělo a chová se přesně jako taková kopie.)

### 16.1 Generické funkce

```
own T fn max<T>(own T a, own T b) where T : Comparable {
    return a > b ? a : b;
}

println("{0}", max(3, 7));          // T = i32, zjištěno z argumentů
println("{0}", max("a", "b"));      // T = string
println("{0}", max<f64>(1.5, 2.0)); // T napsané ručně
```

- Typové parametry se píšou do `<...>` hned za jméno. Obvyklá jména jsou velká písmena (`T`, `K`, `V`); nesmí to být jména typů ani traitů.
- **Typové argumenty se zjistí** z argumentů volání (nejdřív rozhodují hodnoty, které nejsou holé literály: `max(x, 1)` s `x` typu `u8` dá `T = u8`), potom z očekávaného typu (`i32[4] a = fill(0);`). Když je zjistit nejde, napíšou se: `max<i32>(...)`. Ve výrazech berou `<...>` jen jména generických funkcí a struktur, takže `a < b` zůstává porovnání. Metoda nebo funkce typu je má za svým jménem: `wire.next<Move>()`, `Wire::read<Move>(data)`, `List<i32>::make<f64>(x)` (v Rustu `next::<Move>()`); píšou se všechny vlastní typové parametry té funkce v jejich pořadí. Za `<...>` tu musí být `(`: `p.x < n` je porovnání. Kde by šlo obojí, jako `f(p.next < b, c > (d))`, když existuje nějaká funkce `next<...>`, je to volání s typovými argumenty; závorky `(p.next < b)` z toho udělají porovnání.
- Generickou funkci nejde použít jako hodnotu (`f := max;` je chyba).

### 16.2 Omezení: `where`

Co typový parametr umí, určují **jen** jeho omezení, zapsaná jako v C# za hlavičkou: jedno `where` na parametr, traity oddělené čárkami.

```
string fn describe<K, V>(K key, V value)
    where K : Comparable, Printable
    where V : Printable
{ ... }

struct Sorted<T, usize N> where T : Comparable { T[N] items; usize count; }
```

Bez omezení jde hodnotu typu `T` jen předat dál, půjčit a přesunout (`own`). Použít `.copy()` (`Clone`), `<`, `==`, `print` nebo metodu vyžaduje trait: `own T fn max<T>(own T a, own T b) { return a > b ? a : b; }` je chyba *„operator `>` cannot be used with `T`"* s nápovědou `add where T : Comparable`. Volání s typem, kterému trait chybí, se ohlásí u volání: *„`Point` does not have the trait `Comparable`, which `T` of `max` needs"*.

**`'static`** v seznamu říká, že si hodnota nepůjčuje nic, co může skončit dřív než program: všechno, co má, vlastní, nebo si půjčuje jen ze `static` či z literálu. Je pro funkce, které si hodnotu nechají déle, než trvá volání, jako `thread::spawn`: `void fn later<F>(own F f) where F : void FnOnce(), Send, 'static`. Closure, která si půjčuje lokální proměnnou, nevyhoví; chyba proměnnou pojmenuje a poradí `move`. Jako v Rustu se píše jako trait, ale trait to není. Zatím ho smějí chtít jen funkce a metody, ne `struct`, `enum` a `impl`.

### 16.3 Vlastnictví v generickém kódu

`T` se řídí běžnými pravidly (kapitoly 6 a 7) jako typ, který **může být přesouvací**:

- `T x` si argument půjčí ke čtení, `mut T x` ke změně, `own T x` ho převezme; `return a;` z `T fn` vrací výpůjčku parametru, `own T fn` musí vrátit novou hodnotu (`a.copy()` s `where T : Clone`).
- S `where T : Copy` se hodnoty `T` kopírují jako čísla (`b := a;` je kopie, funguje `[v; N]`).
- Pro kopírovací typ je výsledek kopie: `x := p.getFirst();` s `Pair<i32, string>` dá samostatné `i32`, přesně jako kdyby metoda byla napsaná pro `i32`.

### 16.4 Generické struktury a `impl`

```
struct Pair<A, B> { A first; B second; }

impl<A, B> Pair<A, B> where A : Clone where B : Clone {
    A fn getFirst(this) { return this.first; }
    own Pair<B, A> fn swap(this) { return Pair<B, A> { first = own this.second.copy(), second = own this.first.copy() }; }
}

Pair<string, i32> p = own Pair { first = "age", second = 30 };   // argumenty zjištěné z polí
q := own Pair<i32, bool> { first = 1, second = true };           // nebo napsané
```

- Generická struktura se vždy používá s argumenty (`Pair<string, i32>`); samotné `Pair` je chyba, kromě literálu struktury, kde se argumenty zjistí z hodnot polí nebo z očekávaného typu.
- `impl` generické struktury deklaruje své parametry a použije je ve stejném pořadí: `impl<A, B> Pair<A, B>` (jména libovolná). Omezení struktury platí automaticky; `where` za hlavičkou může přidat další a takové metody pak existují jen pro typy, které je splňují.
- `Self` uvnitř `impl` je typ `this` (`Pair<A, B>`).
- Funkce bez `this` se volá `Pair::make(1, 2)` (argumenty se zjistí) nebo `List<u8, 16>::empty()`.
- `copy struct Pair<A, B> where A : Copy where B : Copy` – každé pole musí být kopírovací, takže parametry potřebují `Copy`.

**Generické metody (jako v Rustu).** Metoda (nebo funkce typu bez `this`) smí mít vlastní typové parametry za svým jménem, i v `impl` negenerického typu, s vlastním `where`:

```
impl File {
    pub own Result<File, Error> fn open<P>(P path) where P : AsRef<Path> { ... }
}
impl Path {
    pub own PathBuf fn join<P>(this, P path) where P : AsRef<Path> { ... }
}
f := own File::open("a.txt");          // P = string
g := own File::open(dir.join("b.txt"));   // P = PathBuf
```

Argumenty se najdou z hodnot (vypsané `x.pick<i32>(...)` zatím nejde). Mohou je mít i metody traitů (Rustí `fn hash<H: Hasher>(&self, state: &mut H)`): `void fn feed<S>(this, mut S s) where S : Sink;` v traitu a každý impl napíše stejné parametry se stejnými omezeními (jinak chyba); taková metoda zatím nemůže mít výchozí tělo.

### 16.5 Číselné parametry

Parametr zapsaný s celočíselným typem je **konstantní číslo** známé při kompilaci – základ kolekcí s pevnou kapacitou bez haldy:

```
struct Stack<T, usize N> where T : Copy { T[N] items; usize count; }

impl<T, usize N> Stack<T, N> where T : Copy {
    usize fn capacity(this) { return N; }
}

i32 fn sum<usize N>(i32[N] values) { ... }   // N se zjistí z pole: sum([1, 2, 3])

mut s := own Stack<u8, 16> { items = [0; 16], count = 0 };
```

- `N` může být délka pole (`T[N]`, `[v; N]`) a uvnitř kódu hodnota svého typu.
- Argument je číslo nebo celočíselná konstanta (`List<u8, 16>`, `List<u8, MAX>`), výpočet v `{ }`, nebo se zjistí z délek polí:

```
List<u8, { MAX * 2 }> a = own List::new();
b := own List<u8, { seats(5) }>::new();                  // `const usize fn seats(...)`
List<u8, { MAX > 10 ? 64 : 16 }> c = own List::new();
```

- **Přímo tam stojí jen číslo a jméno, všechno ostatní v `{ }`**, jako v Rustu, protože `<` a `>` jsou i porovnání. Platí to stejně pro typy, funkce i metody (`r.read<u8, { MAX * 2 }>(d)`). Bez `{ }` je to chyba, která ukáže, kam je dát. V `{ }` stojí jeden výpočet bez středníku. (Délka pole `{ }` nepotřebuje: `i32[MAX * 2]`, §5.2.)
- Stejně jako v délce pole (§5.2) smí typový parametr stát jen sám: `Buf<N>`, ne `Buf<N * 2>`.
- Číselný parametr struktury nemusí být délkou žádného pole: `struct Buf<usize N> { usize used; }`. Lambda `N` použít nemůže (zatím).

### 16.6 Traity

Trait vyjmenovává metody, které typ musí mít; `Self` je ten typ. Struktura trait získá pomocí `impl Trait for Struktura`:

```
trait Shape {
    f64 fn area(this);
    string fn name(this);
}

struct Circle { f64 r; }

impl Shape for Circle {
    f64 fn area(this) { return 3.14159 * this.r * this.r; }
    string fn name(this) { return "circle"; }
}

void fn describe<S>(S s) where S : Shape { println("{0}", s.area()); }
```

- Impl musí mít přesně metody traitu se stejným příjemcem, parametry a návratovým typem (`Self` nahrazené strukturou). Metody jsou zároveň běžné metody struktury (`c.area()`).
- Generická struktura implementuje trait pro všechny své argumenty, nebo jen pro ty, které mají určité traity: `impl<T> Printable for Box<T> where T : Printable { ... }` – pak je `Box<i32>` `Printable`, `Box<Point>` jen když je `Point`.
- Enumy dostávají traity stejně (kapitola 9.5).
- Metody traitu berou `this`/`mut this`/`own this`.
- **Lifetimy traitu.** Trait, jehož hodnoty vydávají něco vypůjčeného, může deklarovat lifetime, jako `trait Read<'a>` v Rustu. V `<>` stojí první a stejně ho pojmenuje podmínka i `impl`:
  ```
  trait Read<'a> {
      type Error;
      own Result<string<'a>, Error> fn text(mut this);        // svázané se zdrojem, ne s `this`
  }
  struct Words { string<'x> all; usize at; }
  impl Read<'x> for Words<'x> {                             // lifetime `Words` je lifetime `Read`
      type Error = i32;
      Result<string<'x>, i32> fn text(mut this) { ... }
  }
  struct Access<'r, 'x> { &'r mut Words<'x> words; }        // ze dvou patří `Read` ten `'x`
  impl Read<'x> for Access<'r, 'x> { ... }

  // text žije tak dlouho jako to, z čeho `r` čte, i když `r` skončí
  own Result<string<'t>, R::Error> fn second<R>(own R r) where R : Read<'t> { ... }
  ```
  Lifetime patří traitu, nikdy typovému parametru ani `Self` (`R<'t>`, `Self<'t>` jsou chyby). V podmínce a v `impl` jde vynechat, kde jméno není potřeba (`where R : Read`, `impl Read for Numbers`). Vynechaný v `impl` říká, že to, co si půjčuje sám typ, nemá s lifetimem traitu nic společného, jako v Rustu. `where T : Read, 'static` chce hodnotu, která si nic nepůjčuje (co Rust u takových typů píše jako `for<'a> Read<'a>`).

**Traity pro vestavěné typy.** Jakýkoli kód smí implementovat trait pro číselný typ, `bool`, `char`, `string`, slice (`impl Total for i32[]`, `impl AsRef<u8[]> for u8[]`; impl platí pro každý slice toho typu prvků), všechny slicy (`impl<T> Twice for T[]`, jako Rustí `impl<T> ... for [T]`; nesmí stát vedle implu téhož traitu pro jeden typ slicu) nebo každé pevné pole (`impl<T, usize N> AsRef<T[]> for T[N]`, jako Rustí `impl<T, const N: usize> ... for [T; N]`: vždy pro každý typ prvků a délku, omezení ve `where`; `N` je uvnitř metod délka), jako v Rustu: `impl Twice for i32 { i32 fn twice(this) { return this * 2; } }`, pak `5.twice()`, `x.twice()`. `impl string { ... }`, `impl char { ... }` nebo `impl<T> T[] { ... }` bez traitu je mimo `std` chyba: vlastní metody dává vestavěným typům jen standardní knihovna, jako v Rustu (vědomá výjimka z pravidla, že každý program umí totéž co std); vaše metody jdou přes trait. **Pravidlo sirotka, jako v Rustu:** trait nebo typ musí být z vašeho kódu. `impl Equatable for string` je chyba (obojí je ze standardní knihovny); `impl Index<MyKey> for string` je v pořádku (typ v argumentech traitu je váš); `impl Printable for Point[]` je v pořádku, když je `Point` váš. „Váš kód" znamená vše mimo `std` (Flint zatím nemá balíčky).

**Výchozí těla.** Metoda traitu může mít tělo. `impl`, který metodu vynechá, dostane toto výchozí tělo; `impl`, který ji napíše, ho nahradí:

```
trait Named {
    string fn name(this);                       // tuhle musí napsat každý impl
    own String fn describe(this) {              // výchozí tělo
        return "this is " + this.name();
    }
}

impl Named for Shape { string fn name(this) { ... } }   // describe() je výchozí
impl Named for Dog {
    string fn name(this) { ... }
    own String fn describe(this) { ... }        // vlastní verze
}
```

Výchozí tělo se kontroluje jednou, v traitu, jako generický kód: `this` (a parametr typu `Self`) smí používat jen metody samotného traitu. Typ, který metodu toho jména má v obyčejném `impl`, má obě (viz níže).

**Metody stejného jména.** Typ může mít metodu stejného jména z více traitů, nebo z traitu a z vlastního `impl`, jako v Rustu:

```
trait Pilot  { void fn fly(this); }
trait Wizard { void fn fly(this); }
impl Pilot  for Human { void fn fly(this) { println("plane"); } }
impl Wizard for Human { void fn fly(this) { println("broom"); } }

(h as Pilot).fly();     // plane
(h as Wizard).fly();    // broom
h.fly();                // chyba: `Human` má metodu `fly` z více traitů
```

`(hodnota as Trait).metoda(...)` zavolá metodu toho traitu. Funguje pro každý trait a každou hodnotu, i když nic nejasného není, a hodnota se půjčí nebo předá stejně jako u `hodnota.metoda(...)` (`(h as Pilot).up(3)` potřebuje `mut h`). Pro věci typu je `(Typ as Trait)::jmeno`: funkce bez `this` a konstanta.

```
(h as Pilot).up(3);                 // metoda, na hodnotě
own (Human as Pilot)::make()        // funkce bez `this`, na typu
(Jan as Doctor)::SALARY             // konstanta
(Jan as Teacher<Math>)::SALARY      // trait s typovými argumenty
(T as Doctor)::SALARY               // v generickém kódu
```

- `as` nic nepřevádí, jen říká, který trait se myslí. Stojí proto v závorkách přímo před `.` nebo `::` a `p := h as Pilot;` je chyba. Hodnota se převádí přetypováním `(f64)x` (§12.1); `x as f64` je chyba, která to poradí.
- Je to jediný způsob, jak vybrat trait. Rust má i `Pilot::fly(&h)`; ve Flintu je to chyba, která v nápovědě ukáže nový zápis. Platí pravidlo: `.` patří k hodnotě, `::` k typu.
- Trait musí danou věc deklarovat sám; metoda traitu, který vyžaduje (`trait A : B`), se vybírá přes `as B`. Argumenty generického traitu jde vynechat, když o nich rozhodnou argumenty metody nebo když má typ jen jeden impl toho traitu.
- `x.metoda()` bere nejdřív metodu z vlastního `impl` typu. V generickém kódu rozhodují meze: s `where T : Pilot` je `t.fly()` ta pilotova, s oběma traity se musí trait napsat.
- `(Human as Pilot)::make` bez `( )` je hodnota funkce jako `Human::make`; u typového parametru, n-tice a generického typu jde jen zavolat. Metoda hodnotou být nemůže.

**Generické traity.** Trait smí mít typové parametry: `trait Convert<T> { ... }`. Impl uvede argumenty (`impl Convert<f64> for Celsius`), stejně tak požadavek (`where X : Convert<f64>`); volání zkontroluje, že impl typu má stejné argumenty (*"`Wrap<i32>` has `Convert<i32>`, but `X` of `twice` needs `Convert<f64>`"*). Typ smí mít generický trait jednou pro každou sadu argumentů, jako v Rustu (`Convert<f64>` a `Convert<i32>` zároveň, `Vec2 * f64` i `Vec2 * Vec2`): volání `x.convert()` nebo operátor vybere impl, jehož parametry sedí na argumenty (přesný typ vyhraje nad literálem, který sedí na víc; když nesedí žádný nebo víc než jeden, je to chyba). Typový parametr ho vyžaduje s jednou sadou argumentů.

```
trait Convert<T> { T fn convert(this); }
impl Convert<f64> for Celsius { f64 fn convert(this) { return this.deg * 1.8 + 32.0; } }
impl<T> Convert<T> for Wrap<T> where T : Copy { T fn convert(this) { return this.inner; } }
f64 fn twice<X>(X x) where X : Convert<f64> { return x.convert() * 2.0; }
```

**Traity pro n-tice.** Trait lze dát typu n-tice, jako v Rustu, z jakéhokoli kódu. Části mohou být typy, parametry `impl` nebo obojí, i vnořené (`(A, List<B>)`, `(T[N], i32)`):

```
impl Describe for (string, u16) { ... }                          // jeden typ n-tice
impl<A> Describe for (A, Point) where A : Describe { ... }       // některé části
impl<A, B> Describe for (A, B, i32) where A : Describe where B : Describe { ... }   // každá n-tice této délky
impl<T> Describe for (T, T) { ... }                              // obě části stejného typu
```

- Každá délka je vlastní `impl` (`(A, B)` není `(A, B, C)`), jako v Rustu. Uvnitř jsou `this.0`, `this.1` části a `Self` je typ n-tice.
- Funguje vše, co traity mají: funkce bez `this` (`T::make()`), asociované typy, výchozí metody, generické traity (`impl Into2<f64> for (i32, i32)`), operátory a indexery s vaším typem argumentu.
- `impl (A, B) { ... }` bez traitu je chyba, stejně jako parametr, který není ani v n-tici, ani v argumentech traitu. Orphan rule je jako v Rustu: trait ze std nelze dát n-tici, ani když jsou uvnitř vaše typy (`impl Printable for (Point, i32)` je chyba), ledaže je váš typ argumentem traitu.
- Dva impl jednoho traitu, které sedí na stejnou n-tici, jsou chyba (`(A, i32)` a `(string, B)` sedí oba na `(string, i32)`). Rozhodují jen typy, ne `where`: Rust takovou dvojici přijme i tehdy, když `where` dokazuje, že se nikdy nepotkají; Flint to zatím neumí.
- Číselný literál v n-tici předané generickému kódu dostane typ jediného `impl`, který sedí, jako při odvozování v Rustu: `connect(("localhost", 80))` s `impl ... for (string, u16)` udělá z 80 `u16`.

**Traity pro `Result` a `void`.** `Result<T, E>` dostává traity podle stejných pravidel jako n-tice: `impl<T, E> MyTrait for Result<T, E> where T : MyTrait { ... }`, `impl MyTrait for Result<i32, string>`; vestavěné metody (`isOk`, `unwrap`...) zůstávají. `T` tu může být `void` (`Result<void, E>`), proto jde napsat i `impl MyTrait for void { ... }`, jako `impl MyTrait for ()` v Rustu. `Option` zatím `impl` mít nemůže.

**Blanket impl.** `impl<T> Trait for T` dá trait každému typu, nebo s `where` každému typu, který má jiné traity, jako blanket impl v Rustu: `impl<T> Describe for T where T : Printable { void fn describe(this) { println("value: {0}", this); } }`, pak `5.describe()`, `"hi".describe()`, i na strukturách a v generickém kódu. Takto lze dát jen trait (`impl<T> T { ... }` je chyba); orphan rule chce, aby trait byl váš. Typ může mít blanket impl i vlastní impl téhož generického traitu s jinými argumenty (`Borrow<T> for T` a `Borrow<string> for String`); volání vybírá podle argumentů traitu, vlastní impl typu má přednost. Omezení: dva blanket impl zatím nemohou mít metodu stejného jména.

**Parametry impl použité jen traitem.** Parametr `impl<...>` se smí objevit jen v argumentech traitu, jako v Rustu: `impl<K, V, Q> Index<Q> for HashMap<K, V> where K : Borrow<Q> where Q : Hash, Equatable` zajistí, že `ages["Bob"]` funguje na `HashMap<String, i32>`. Takový parametr se stane typovým parametrem každé metody toho impl a volí se při každém použití podle argumentů (`Q = string`); číselný literál dostane typ, který `where` dovolí (`m[5]` na `HashMap<u64, V>` je `u64`). Argumentem traitu může být i typ, který takové parametry (typy nebo čísla) obsahuje, a impl může být pro jakýkoli typ: `impl<T, usize N> Equatable<List<T, N>> for T[]` (`slice == list` ve `std::heapless`), `impl<usize R, usize C> Mul<Matrix<R, C>> for f32` (`2.0 * m` pro matici jakékoli velikosti). `where` o takovém parametru se kontroluje při každém použití, i ve `where S : Mul<Matrix<2, 3>>`. Parametr, který nepoužije typ ani argumenty traitu, je chyba, stejně jako druhý impl téhož traitu pro týž typ, který by mohl sedět na stejné argumenty (`Mix<G<T>>` a `Mix<G<bool>>`; `Mix<G<T>>` a `Mix<i32>` vedle sebe být smějí).

**Metoda může vyžadovat trait parametru svého impl**, jako Rust: `bool fn same<Q>(this, Q q) where T : Borrow<Q> where Q : Equatable` v `impl<T> Box2<T>`. Uvnitř metody `T` ten trait má; volání ho zkontroluje s `T` z příjemce a `Q` z argumentů (*"`same` needs `i32 : Borrow<string>` here"*). Smí to jen metoda s vlastními typovými parametry.

**Metody bez `this`.** Metoda traitu nemusí mít `this` (`own Self fn make();`, `i32 fn size();`); impl ji dá jako každou funkci typu a generický kód ji volá na typovém parametru: `own T fn build<T>() where T : Make { return T::make(); }`. (Ve výchozím těle traitu `Self::make()` zatím nejde.)

**Konstanty traitů.** Trait může po každém typu chtít konstantu, jako v Rustu. Když má hodnotu, je to výchozí hodnota, kterou `impl` smí nahradit:

```
trait Shape {
    const u32 SIDES;                        // hodnotu musí dát každý `impl`
    const u32 CORNERS = Self::SIDES;        // výchozí hodnota
}
impl Shape for Square { const u32 SIDES = 4; }

u32 fn both<A, B>() where A : Shape where B : Shape { return A::SIDES + B::SIDES; }
println("{0} {1}", Square::SIDES, Square::CORNERS);     // 4 4
```

- `impl` dá konstantu s typem z traitu; chybějící konstanta, konstanta, kterou trait nemá, a jiný typ jsou chyby. `pub` se nepíše: konstanty jsou veřejné stejně jako trait.
- Generický kód ji čte z typového parametru (`T::SIDES`, i `T::Error::CODE` u asociovaného typu), výchozí metody a hodnoty traitu ze `Self`. Taková hodnota není známá dřív než typ, proto nemůže být délkou (`i32[T::SIDES]` je chyba, jako v Rustu). Počítá se při překladu pro každý použitý typ: s `const u32 ANGLE = 360 / Self::SIDES;` se program přeloží, dokud nic nepoužije `ANGLE` typu, který má `SIDES = 0`.
- `Typ::JMENO` bere nejdřív konstantu z vlastního `impl` typu, potom z traitu. Když typ dostane konstantu toho jména ze dvou traitů, je to chyba; `(Square as Shape)::SIDES` řekne, která se myslí (v Rustu `<Square as Shape>::SIDES`), i jako délka: `i32[(Square as Shape)::SIDES]`.
- Konstanty může mít každý typ, který může mít trait: `i32::SIDES`, řezy, n-tice. S `impl<T> Twice for T where T : Shape { const u32 TWICE = T::SIDES * 2; }` má `TWICE` každý typ s `Shape`: `Square::TWICE` a v generickém kódu s `where T : Shape` i `T::TWICE`.

**Asociované typy.** Trait může nechat typ na každém impl, jako Rust: `type Output;` v traitu (jeho metody používají `Output` nebo `Self::Output`), `type Output = Vec2;` v každém impl (povinně, jako v Rustu, i když to už říká návratový typ metody). Generický kód ho píše `T::Output` (z traitu `T`, který ho má; když ho mají dva traity, je `T::Output` chyba).

```
trait Plus<T> {
    type Output;
    own Output fn plus(this, T other);
}
impl Plus<Vec2> for Vec2 {
    type Output = Vec2;
    Vec2 fn plus(this, Vec2 o) { return Vec2 { x = this.x + o.x, y = this.y + o.y }; }
}
own T::Output fn sum<T>(T a, T b) where T : Plus<T> { return a.plus(b); }
```

**Asociovaný typ v požadavku.** `where I : Iterator<Item = T>` chce iterátor hodnot `T` (jako v Rustu); v argumentech traitu stojí za typy: `where M : Convert<i32, Output = f64>`. Jiný typ je chyba v místě volání (*"`Item` of `C` is `i32`, but `I` of `f` needs `Iterator<Item = u8>`"*). Trait může stejně omezit svůj vlastní asociovaný typ: `type IntoIter : Iterator<Item = Item>;`. Omezení (zatím): v požadavku metody na parametr jejího `impl` se psát nedá, píše se u `impl`.

**Výchozí typ parametru traitu.** `trait Equatable<T = Self> { ... }`: kdo argument nenapíše, dostane výchozí typ, jako v Rustu (`PartialEq<Rhs = Self>`). `impl Equatable for P` je tedy `P` s `P`, `impl Equatable<i32> for P` je `P` s `i32` a typ může mít obojí; stejně v `where`. Smí to jakýkoli trait. Výchozí typ může být jakýkoli typ, i složený ze `Self` a dřívějších parametrů (`trait A<T = List<Self>, U = Option<T>>`); parametry s výchozím typem jsou až za ostatními.

**Nadtraity.** `trait Loud : Named { ... }`: typ s `Loud` musí mít i `Named` (impl bez něj je chyba), požadavek `where T : Loud` přinese i `Named` a metody `Loud` smějí používat metody a asociované typy `Named`. I asociovaný typ může mít požadavky: `where T::Label : Printable`. Impl smí chtít méně než trait: metoda s `this` splní metodu traitu s `mut this`.

**Záměrný rozdíl od Rustu: impl smí chtít méně.** Rust chce příjemce přesně tak, jak ho píše trait (`&mut self` zůstane `&mut self`). Ve Flintu metoda s `this` splní i metodu traitu s `mut this` (nikdy obráceně). Kód, který typ zná, použije příjemce z implu: `addAssign(this, ...)` v `Atomic` dovolí `COUNT += 1` na ne-`mut` `static`. Generický kód zná jen trait, takže tam platí příjemce traitu: ve `void fn f<T>(T x) where T : AddAssign<i32> { x += 1; }` musí být `x` `mut` (`mut T x`), i pro `T`, jehož impl bere jen `this`. Požadavek tak nikdy neslíbí víc, než říká trait.

### 16.7 Vestavěné traity

Vestavěné traity jsou obyčejný kód Flintu v `std/core.fl` (modul `std::core`, jako Rustí `core`) a každý soubor je vidí přes prelude (§17.2). Kompilátor je zná jen podle této cesty (`std::core::Add` je `+`, jako lang items v Rustu), nikdy ne typy, které je implementují. Soubor smí jejich jména použít i pro vlastní věci (vlastní deklarace vyhraje nad prelude). Traity s asociovaným typem ho potřebují v každém impl: `Deref` / `DerefMut` (`type Target = T;`), `Index<K>` / `IndexMut<K>` (`type Output = T;`), `Sliceable` (`type Item = T;`), `Iterable` (`type Iter = X;`), `Add<T>`... / `Neg` / `Not` (`type Output = R;`).

Známé výjimky (k revizi): `Copy` a `Enum` přiděluje kompilátor (`copy struct`, enumy bez dat), `Printable` používá vestavěný typ `Writer` a čísla a `bool` dostávají operátorové traity od kompilátoru (viz *Traity obyčejných operátorů*).

| Trait | Metoda | Umožní | Vestavěné typy, které ho mají |
|---|---|---|---|
| `Comparable` | `i32 fn compare(this, Self other)` (záporné / 0 / kladné) | `<` `>` `<=` `>=` | čísla, `char`, `string`; ve std `bool`, `String`, `Box<T>`, `List<T>`, `Option<T>` (`None` první), pole, řezy a n-tice (do 8) porovnatelných hodnot, prvek po prvku |
| `Equatable<T = Self>` | `bool fn equals(this, T other)` | `==` `!=`; `T` je typ pravé strany (`impl Equatable<i32> for P` dá `p == 5`; `5 == p` chce `impl Equatable<P> for i32`), pole se přitom půjčí jako slice | čísla, `bool`, `string`, enumy, ukazatele, n-tice, pole a slicy porovnatelných hodnot; ve std `List<T>` s `T[]` a obráceně |
| `Printable` | `void fn write(this, mut Writer out)` | `print`, `string::format`, `toString()` | čísla, `bool`, text, enumy, n-tice a pole tisknutelných hodnot |
| `Copy` | – | automatické kopie | kopírovací typy (kapitola 6.1); deklaruje se `copy struct`, nikdy přes `impl` |
| `Sliceable` | `T[] fn slice(this)` | `x[i]`, `x[$]`, `x[a..b]`, `foreach` (i `mut`), předání `x` tam, kde se čeká `T[]` / `mut T[]` | – (pole a slicy se tak chovají samy) |
| `Iterable` | `X fn iter(this)` (`X` = pole, slice, typ se `Sliceable` nebo `Iterator`) | `foreach (v in x)` prochází `x.iter()` (jen čtení) | – |
| `Iterator` | `own Option<Item> fn next(mut this)` (`type Item = T;`) | `foreach (v in it)`: `next()` až do `None` (§13.2). Každý dostane i `skip(n)` (bez prvních `n`) a `sizeHint()` → `(usize, Option<usize>)` (kolik hodnot nejméně a nejvíc přijde; přepisuje ho ten, kdo to ví) | `fs::ReadDir` |
| `IntoIterator` | `own IntoIter fn intoIter(own this)` (`type Item = T; type IntoIter = I;`) | nic v jazyce: funkce berou `own I items where I : IntoIterator<Item = T>` | každý `Iterator` (sám sebe), rozsahy, `List<T>` (dá své hodnoty) |
| `Extend<T>` | `void fn extend<I>(mut this, own I items) where I : IntoIterator<Item = T>` | nic v jazyce: `list.extend(own other)`, `list.extend(0..<5)` | `List<T>`, `String` (`char`, `string`, `String`), `HashMap<K, V>` (dvojice `(K, V)`), `HashSet<T>` |
| `RangeBounds<T>` | `Bound<T> fn startBound(this)`, `endBound(this)` | nic v jazyce: funkce berou jakýkoli rozsah (`list.drain(1..)`) | všechny rozsahy; `..` jen pro `usize` |
| `AsRef<T>` | `T fn asRef(this)` (levná výpůjčka jako `T`) | jazyk nic: funkce berou `P path where P : AsRef<Path>` nebo `C data where C : AsRef<u8[]>` (jako Rust) | `string` a `u8[]` jako `u8[]`, každé pole `T[N]` jako `T[]`, `string` jako `string`; ve std i `String`, `List<T>` (jako `T[]`), `Path`, `PathBuf` |
| `Default` | `own Self fn default()` | jazyk nic: generický kód volá `T::default()`, `entry(k).orDefault()` | čísla (0), `bool` (`false`), `char` (`'\0'`), `string` (`""`), pole `T[N]` z nich; v std `String`, `List<T>`, `Box<T>`, `HashMap<K, V>`, `HashSet<T>` (prázdné), `Option<T>` (`None`), n-tice (do 8). Vlastní typy ho dostanou přes `#[derive(Default)]` nebo ručně. Rozdíly od Rustu: `i32::default()` zatím nejde volat přímo na vestavěném typu (`T::default()` s `T = i32` funguje) |
| `Enum` | `usize fn index(this)` (`E::count()` je taky `usize`) a `E::count()`, `E::fromIndex(i)` | pořadí varianty (§9.4) | každý enum bez dat; nikdy přes `impl`. Zahrnuje `Copy`, `Equatable`, `Printable` |
| `Clone` | `own Self fn copy(this)` | `own x.copy()` | každý typ bez `Drop`, jehož části ho mají všechny (čísla, `bool`, ukazatele, n-tice, pole, enumy, struktury); ve std i `Box`, `List`, `String`, `heapless::List` |
| `Fn`, `FnMut`, `FnOnce` | ve `where` se píše `bool Fn(i32)` | volání: `f(x)` s `where F : bool Fn(i32)` (§8.4) | funkce a lambdy; nikdy přes `impl` |
| `Drop` | `void fn drop(mut this)` | spustí se samo, když vlastník hodnoty skončí | `Box` a `List` z `std::heap`, `Arc`, `MutexGuard` |
| `Deref` | `T fn deref(this)` (výpůjčka hodnoty uvnitř) | `.pole` / `.metoda()` dosáhnou na hodnotu uvnitř (automatická dereference), `*b` je ta hodnota | `Box`, `Arc`, `MutexGuard` |
| `DerefMut` | `mut T fn derefMut(mut this)` (stejné `T`) | změny přes `.pole` / metody s `mut this` / `*b = v`; potřebuje i `Deref` | `Box`, `MutexGuard` |
| `Index<K>` | `T fn index(this, K key)` | `x[klíč]` s klíčem typu `K` (jeden impl pro každý typ klíče); pro struktury, enumy a vestavěné typy | – |
| `IndexMut<K>` | `mut T fn indexMut(mut this, K key)` (stejné `T`) | změny `x[klíč]`; potřebuje i `Index<K>` | – |
| `Get<T>` | `T fn get(this)` (kopie, `T` je `Copy`) | místo čtené jako hodnota: `x := c`, `println("{0}", c)`, `c > 5` | `Atomic` |
| `Set<T>` | `void fn set(this nebo mut this, T value)` | `c = v` s hodnotou `T` (hodnota samotného typu je dál obyčejné přiřazení) | `Atomic` |
| `AddAssign<T>`, `SubAssign<T>`, `MulAssign<T>`, `DivAssign<T>`, `RemAssign<T>` | `void fn addAssign(this nebo mut this, T value)` … | `c += v`, `-=`, `*=`, `/=`, `%=`; s celočíselným `T` i `c++;` / `c--;` (jen jako příkazy, nemají hodnotu) | `Atomic` (`AddAssign`, `SubAssign`) |
| `BitAndAssign<T>`, `BitOrAssign<T>`, `BitXorAssign<T>`, `ShlAssign<T>`, `ShrAssign<T>` | `void fn bitAndAssign(this nebo mut this, T value)`, `bitOrAssign`, `bitXorAssign`, `shlAssign`, `shrAssign` | `c &= v`, `\|=`, `^=`, `<<=`, `>>=` (§14.5) | `Atomic` (první tři) |
| `OneAccessPerStatement` | žádné (značka) | místo tohoto typu smí být v příkazu jen jednou: `c = c + 1`, `x := c + c` jsou chyby | `Atomic` |
| `InnerMut` | žádné (značka) | hodnota se smí měnit přes výpůjčku jen pro čtení (`this`): uvnitř `unsafe` smějí jeho metody přidat `mut` ukazateli do ní (§15.5a). `const` takové hodnoty (nebo hodnoty, která ji obsahuje) je chyba, `.copy()` je chyba, `copy` typ ho mít nemůže | `Atomic`, `Mutex`, `OnceLock`, `LazyLock` |
| `Send` | žádné (značka, `unsafe trait`) | hodnota smí přejít do jiného vlákna (níže) | všechno kromě ukazatelů a toho, co je obsahuje |
| `Sync` | žádné (značka, `unsafe trait`) | hodnotu smí číst několik vláken najednou; potřebuje ho `static` (níže) | všechno kromě ukazatelů, typů s `InnerMut` a toho, co je obsahuje |
| `Termination` | `i32 fn report(own this)` | výsledek `main`: jeho návratový kód (§2) | `void`, `i32`, `Result<T, E>` |
| `NoDrop` | žádná (jen značka) | pole typu se na konci hodnoty neuklidí; typ smí být polem `union` (§9.6). Ne s `Drop` ani `copy` | `ManuallyDrop` |
| `Add<T>`, `Sub<T>`, `Mul<T>`, `Div<T>`, `Rem<T>`, `BitAnd<T>`, `BitOr<T>`, `BitXor<T>`, `Shl<T>`, `Shr<T>` | `R fn add(this, T other)`, `sub`, `mul`, `div`, `rem`, `bitAnd`, `bitOr`, `bitXor`, `shl`, `shr` | `a + b` s `b` typu `T` dá `R` (kopírovaný typ, nebo `own R fn` pro novou hodnotu přesouvaného typu); `T` je pravá strana | čísla (`Add<i32> for i32`..., `Shl`/`Shr` s libovolným celým číslem), `bool` (`BitAnd<bool>`...) |
| `Neg`, `Not` | `R fn neg(this)`, `R fn not(this)` | `-a`, `!a` | celá čísla se znaménkem a desetinná (`Neg`), celá čísla a `bool` (`Not`) |

Struktura s `impl Comparable` / `impl Equatable` / `impl Printable` může operátory a `print` používat přímo (`p < q`, `p == q`, `println("{0}", p)`, i uvnitř n-tic a polí). Metody existují i na vestavěných typech: `3.compare(5)`, `"a".equals(b)`, `own "x".toString()`. Aritmetické a bitové operátory jdou přes traity `Add`... níže.

**`NoDrop`** říká, že pole typu se na konci jeho hodnoty neuklidí: udělá to ten, kdo ji má. Z toho je `ManuallyDrop` a použít to může každý program: `impl NoDrop for Handle { }`. Jen pro struktury a uniony, které nejsou `copy`; spolu s `Drop` je to chyba. (Rust takový trait nemá: umí to jen jeho `ManuallyDrop`, který zná překladač.)

**`Send` a `Sync`** (jako v Rustu) říkají, co smějí s typem dělat vlákna. `Send`: hodnotu jde předat jinému vláknu. `Sync`: několik vláken smí najednou používat tutéž hodnotu přes výpůjčky jen pro čtení; vypůjčené `T` (`T x`, `&T`) je `Send` právě tehdy, když je `T` `Sync`.

- U obyčejných typů je nikdo nepíše: typ je má, když je mají **všechny jeho části** (pole, prvky, to, co si nechává closure). Syrové ukazatele nemají ani jeden, protože kompilátor neví, kdo další je má, a typ s `InnerMut` nemá sám od sebe `Sync`.
- Kdo napíše typ s ukazatelem nebo `InnerMut`, který je mezi vlákny bezpečný, řekne to: `unsafe impl Send for Handle { }`, u generického typu s tím, co potřebuje, `unsafe impl<T> Sync for Lock<T> where T : Send { }`. Je to `unsafe`, protože to kompilátor ověřit neumí. Kompilátor zná jen význam těch dvou traitů, žádný typ knihovny: `Box`, `Mutex`, `Atomic` i `Arc` mají tyto řádky ve svém kódu ve Flintu také.
- Funkce, která předává hodnotu jinému vláknu, to chce v hlavičce: `where T : Send`. Typ, který nevyhoví, dá chybu, která pojmenuje příčinu: *„it uses `g`, a `std::sync::MutexGuard<i32>`"*.
- Typ ne-`mut` `static` musí být `Sync`.

**`unsafe trait`**: trait může říct, že ten, kdo ho implementuje, slibuje něco, co kompilátor ověřit neumí. Deklaruje se `unsafe trait Name { }` a potom potřebuje `unsafe impl Name for T { }`; `unsafe impl` obyčejného traitu je chyba. Deklarovat ho smí každý program.

**`InnerMut`** („vnitřní měnitelnost“, jako `UnsafeCell` v Rustu, jen trait místo zvláštního typu) je způsob, jak typ řekne, že se mění přes `this`. Je to jediný způsob: žádný typ knihovny nemá práva, která program nemá. Program si může napsat vlastní:

```
struct Counter { u32 hits; }
impl InnerMut for Counter { }
impl Counter {
    void fn hit(this) { unsafe { atomicAdd((*mut u32)&this.hits, 1, Ordering::Relaxed); } }
}
static Counter C = Counter { hits = 0 };     // obyčejný `static`, mění ho C.hit()
```

**Operátorové traity** (`Get`, `Set`, `...Assign`, `OneAccessPerStatement`) fungují pro jakýkoli typ, stejně jako `Deref` a `Index`; kompilátor zná traity, ne typy, které je implementují. Metoda smí brát `this` (hodnota se mění přes výpůjčku jen pro čtení, jako `Atomic` v ne-`mut` `static`) nebo `mut this` (pak musí být proměnná `mut`). Místo takového typu jedná přes ně jen tam, kde se čeká hodnota jiného typu: parametr, pole nebo `own` samotného typu, volání metody (`c.swap(...)`), `.pole` a `[ ]` dál pracují se samotnou hodnotou. Kontrola si použití zapamatuje, přepíše je na volání metod (`c.get()`, `c.set(5)`, `c.addAssign(1)`) a program zkontroluje znovu, takže interpret i nativní překladač vidí jen obyčejná volání.

**Traity obyčejných operátorů** (`Add`, `Sub`, ..., `Neg`, `Not`), jako Rustí `std::ops`: `a + b` se strukturou nebo enumem `a` se stane `a.add(b)`, `-a` se stane `a.neg()`. Metoda čte `this` a pravou stranu a dává novou hodnotu; co dává (`R`, `type Output` traitu), je typ výsledku operátoru. Vlevo může být i vestavěný typ s takovým impl (`impl Mul<Vec2> for f32` dá `k * v`); číselný literál tam dostane typ, který ten impl má (`2.0 * v`), pokud je jen jeden. Typ smí mít každý trait jednou pro každý typ pravé strany (`Mul<f64>` i `Mul<Vec2>`); operátor vybere impl podle typu pravé strany a stejně tak `c += v`, `c = v` vyberou svůj `AddAssign<T>` / `Set<T>`. Jako v Rustu `a += b` **nespadne** na `a = a + b`: potřebuje `AddAssign` (chyba to řekne). Spojování textů přes `+` je zatím vestavěné (přesune se do std).

Čísla a `bool` tyto traity mají také, takže je omezení mohou vyžadovat: `where T : Copy, Add<T>` přijme `i32`, `f64` i `copy struct` s `impl Add`, ale ne `bool`. Je to **známá výjimka**: kompilátor je vestavěným typům dává sám, místo `impl Add<i32> for i32 { ... }` vypsaných v `std/core.fl` (asi 150 implů; Rust je generuje makry); k revizi. Operátory na typovém parametru (`a + b` s `a` typu `T`, i s `where T : Add<T>`) zatím nejdou: omezení jen určuje, které typy sedí (jako `fetchAdd` u `Atomic`, §17.8).

```
copy struct Vec2 { f64 x; f64 y; }
impl Add<Vec2> for Vec2 { type Output = Vec2; Vec2 fn add(this, Vec2 o) { return Vec2 { x = this.x + o.x, y = this.y + o.y }; } }
impl Mul<f64> for Vec2 { type Output = Vec2; Vec2 fn mul(this, f64 k) { return Vec2 { x = this.x * k, y = this.y * k }; } }
impl Mul<Vec2> for Vec2 { type Output = f64; f64 fn mul(this, Vec2 o) { return this.x * o.x + this.y * o.y; } }
impl Neg for Vec2 { type Output = Vec2; Vec2 fn neg(this) { return Vec2 { x = -this.x, y = -this.y }; } }
c := a + b * 2.0;   d := -c;   dot := a * b;
```

**`Printable`** zapíše text hodnoty do `Writer` (jako Rustí `Display` s `Formatter`), takže výpis nikdy nepotřebuje haldu:

```
impl Printable for Point {
    void fn write(this, mut Writer out) {
        out.format("({0}, {1})", this.x, this.y);   // nebo out.write(hodnota) pro jednu hodnotu
    }
}
println("{0}", p);                     // (1, 2)
t := own p.toString();        // stejný text jako nový `String`
```

`Writer` je vestavěný typ, který existuje jen jako tento parametr; má `out.write(hodnota)` (jakákoli tisknutelná hodnota) a `out.format(text, hodnoty...)` (§12.2). Staré `own string fn toString(this)` v `impl Printable` dá chybu, která vysvětlí `write`.

**`std::fmt::Write`** (v Rustu `core::fmt::Write`) je pro všechno, kam jde poslat text: displej, sériovou linku, log. Typ řekne, jak poslat kus textu, a dostane `format` s pravidly a kontrolou při překladu podle §12.2:

```flint
use std::fmt;

struct Display { ... }
impl fmt::Write for Display {
    Result<void, fmt::Error> fn writeText(mut this, string text) { ...; return Ok(); }
}

display.format("{0} ms, best {1}", time, best).unwrap();
void fn report<W>(mut W out, i32 time) where W : fmt::Write { out.format("{0} ms", time).unwrap(); }
```

`format` je výchozí metoda, takže funguje na každém typu s tímto traitem, i v generickém kódu (Rust: `write!(display, ...)`). Nepotřebuje heap: v programu `#![noStd]` (§18.5) jde každý kousek hned do `writeText` a text může být libovolně dlouhý; v ostatních programech se text nejdřív složí a `writeText` ho dostane celý. Když `writeText` vrátí chybu, nic dalšího se neposílá a `format` ji vrátí. `fmt::Error` říká jen to, že zápis selhal, jako v Rustu.

**`Clone`** říká, jak `own x.copy()` vyrobí další hodnotu. U obyčejných typů ho nikdo psát nemusí: typ ho má, když ho mají všechny jeho části (Rust potřebuje `#[derive(Clone)]`, tady je to automatické). Typ s `Drop` ho nemá, protože dvě kopie by uklidily totéž dvakrát; dostane ho z vlastního `impl`, který zkopíruje to, co hodnota vlastní:

```
impl<T> Clone for Vec<T> where T : Clone {
    own Vec<T> fn copy(this) {
        mut v := own Vec<T>::new();
        foreach (x in this.all()) { v.push(own x.copy()); }
        return v;
    }
}
```

`x.copy()` na typu bez `Clone` (i když ho nemá jen některá jeho část, např. struktura, která drží `File`) je chyba, která tu část jmenuje. Generický kód si ho vyžádá přes `where T : Clone`; typ s `Copy` ho má také.

**`Drop`** je kód, který se spustí při úklidu hodnoty: když skončí proměnná, která ji vlastní (na konci svého bloku, i přes `return`, `break` a `try`), když se do ní přiřadí nová hodnota, nebo když je hodnota dočasná a nikdo si ji nenechá (na konci příkazu). Proměnné se uklízejí v opačném pořadí, než byly deklarované; `drop` struktury proběhne dřív, než se uklidí její pole (v jejich pořadí); seznam uklízí své hodnoty popořadě. Hodnotu, která byla předána (`own x`, i jen v jedné větvi `if`), uklidí jen její nový vlastník, takže přesně jednou. `Drop` může mít jen obyčejná `struct` (ne `copy struct`, ne enum) a `x.drop()` nejde zavolat ručně. Hodnotu jde ukončit před koncem jejího bloku tak, že ji dáš do samostatného bloku (§13), nebo ji předáš funkci `drop(own x)` (`std::mem`, v prelude): ta hodnotu převezme a hned ukončí, takže se její `Drop` spustí tam a `x` už potom nejde použít. Jako v Rustu je `drop` obyčejná prázdná funkce `pub void fn drop<T>(own T value) { }`.

```
struct File { string name; }
impl Drop for File {
    void fn drop(mut this) { println("zavírám {0}", this.name); }
}
```

`drop` smí použít to, co si hodnota půjčuje, takže to musí žít déle než ona (v Rustu „drop check“). Platí to pro typ s `Drop`, který drží výpůjčku, a pro všechno, co takovou hodnotu vlastní (struktura, enum, n-tice, pole, closure, `List<Show>`):

```
struct Show { string text; }
impl Drop for Show { void fn drop(mut this) { println("{0}", this.text); } }

mut a := own Show { text = "x" };
s := own String::from("hello");
a.text = s;                 // chyba: `a` borrows `s`, which ends before `a` is cleaned up
```

Deklaruj `s` před `a`. Ze stejného důvodu nejde `s` měnit ani předat, dokud `a` žije, i když se `a` už nepoužívá; nejdřív ho ukonči pomocí `drop(own a)` nebo samostatným blokem.

U generického typu se stejně počítá i typový argument, který si něco půjčuje, tedy i u `Box`, `List`, `HashMap` a dalších kolekcí: co drží `List<string>` nebo `List<&i32>`, musí být deklarované před seznamem a zůstává vypůjčené, dokud seznam neskončí. (Vlastní kolekce Rustu jsou tu díky nestabilnímu `#[may_dangle]` mírnější; kolekce napsaná v programu v Rustu se chová jako tady.)

**`Deref` a `DerefMut`: automatická dereference** (jako v Rustu). Typ, který obaluje jednu hodnotu (`Box<T>`, strážce `Mutex`, struktura programu), dovolí používat hodnotu uvnitř přímo přes sebe:

```
mut b := own Box::new(own Player { name = own String::from("Jan"), hp = 10 });
println("{0}", b.hp);          // b.deref().hp
b.hp = 20;            // b.derefMut().hp = 20
b.heal(5);            // b.derefMut().heal(5)  (`heal` má `mut this`)
foreach (i in b.items) { ... }
```

- Platí pro `.pole` a `.metoda()` (i `.len` obaleného pole) a také pro `[ ]`, výřezy (`g[1..3]`) a `foreach` na obalu pole nebo seznamu (`TABLE[3]`, `g[0] = 5`, `foreach (x in g)`), jako v Rustu. `.pole` / `.metoda()` jdou přes obal jen tehdy, když obal sám takové pole nebo metodu nemá: jeho vlastní vyhrávají (proto `Box` dál má `get`, `set`, `take`). Obaly v obalech se otevírají postupně (`Box<Box<Pos>>`).
- Soukromé pole nebo metoda obalu nezakrývá stejně pojmenovanou část hodnoty uvnitř před kódem, který to soukromé použít nesmí (jako v Rustu): `b.data` na `Box<Point>` je `data` toho `Point`.
- Čtení použije `deref`, změna (`=`, `+=`, `++`, `mut` výpůjčka, `f(mut b.x)`, metoda s `mut this`) použije `derefMut`; bez `impl DerefMut` je změna chyba. Proměnná obalu musí změnu dovolit (`mut b`), stejně jako u jeho vlastních polí.
- Metodu s `own this` přes obal volat nejde (vzala by hodnotu ven); nejdřív ji vyndej (`own b.take()`).
- `deref` vrací výpůjčku hodnoty (`T fn deref(this) { return this.value; }`), `derefMut` `mut` výpůjčku stejného typu; jiné hlavičky jsou chyba. Mít je mohou jen struktury.
- `*b` je celá hodnota uvnitř (jako v Rustu) a je bezpečné: nepotřebuje `unsafe`, protože existenci hodnoty zaručuje sám obal. `*b = v;`, `*b += 1;`, `(*b)++`, `*g = *g * 10;` ji mění (přes `derefMut`), `x := *b;` ji čte (u kopírovaných typů kopie, u ostatních výpůjčka hodnoty uvnitř pro čtení, po tu dobu je `b` vypůjčené), `(*b).x`, `(*b).push(5)`, `**bb` pro obal v obalu. Hodnotu nejde pomocí `*` vyndat (`own *b` je chyba); použij metodu obalu (`own b.take()`) nebo kopii (`own (*b).copy()`).
- `*` na surovém ukazateli (§15.3) dál potřebuje `unsafe`.
- **Deref coercion, jako v Rustu.** Kde se čeká výpůjčka `T` (parametr, proměnná s typem `T t = x;`, přiřazení, `return`) a hodnota je typu, jehož `deref` vede k `T` (i přes několik kroků), překladač půjčí `*x` (`**x` ...): `greet(name)` se `String name` za `string`, `show(b)` s `Box<Player>` za `Player`, `heal(mut b)` půjčí `mut *b` přes `derefMut`. Nic z toho nezná `String`: std píše `impl Deref for String { type Target = string; ... }` (a pro `String<N>`) a stejně to může udělat jakýkoli typ programu. Nová hodnota se půjčí jen parametru, na dobu volání (`greet(own String::from("x"))`); proměnná si výpůjčku nové hodnoty nechat nemůže (`string s = own n.toString();` je chyba), a stejně tak pole ani `return`: `string fn name() { return String::from("x"); }` nebo `p.name = make();` je chyba jako v Rustu (nový `String` skončí s příkazem); vrátí se jako `own String fn`. Parametr `own` coercion nikdy nedostane.

**`Index<K>` a `IndexMut<K>`: indexery** (jako v Rustu; v C# `this[...]`). `x[klíč]` s klíčem libovolného typu, třeba `string`:

```
impl Index<string> for Config {
    type Output = Entry;
    Entry fn index(this, string key) { return this.items[this.find(key)]; }
}
impl IndexMut<string> for Config {
    type Output = Entry;
    mut Entry fn indexMut(mut this, string key) { return this.items[this.find(key)]; }
}
impl Index<i32> for Config {           // druhý indexer pro jiný typ klíče
    type Output = i32;
    i32 fn index(this, i32 i) { return this.items[i].value; }
}

println("{0}", cfg["port"].value);   // index
cfg["port"].value = 8080;   // indexMut (cfg musí být `mut`)
cfg["log"].hist.push(5);    // metoda s `mut this`: indexMut
e := cfg["port"];           // výpůjčka: cfg zůstává vypůjčené, dokud se e používá
println("{0}", cfg[0]);
```

- Typ může mít jeden `Index<K>` pro každý typ klíče; `x[klíč]` vybere ten, jehož typ klíče odpovídá typu `klíč` (celočíselný literál se hodí k libovolnému celočíselnému klíči, když je jen jeden). Typ klíče bez indexeru je chyba, která vypíše možné typy klíčů.
- `index` bere `this` a klíč a vrací výpůjčku prvku (nebo kopii čísla); `indexMut` bere `mut this` a stejný klíč a vrací `mut` výpůjčku stejného typu a potřebuje `Index<K>` pro stejný klíč. Změna prvku (`=`, `+=`, `++`, metoda s `mut this`) jde přes `indexMut`; bez `IndexMut<K>` je to chyba.
- `indexMut` smí vrátit číslo: `mut i32 fn indexMut(mut this, string key) { return this.values[this.find(key)]; }`, takže `counts["a"] += 1`, `counts["a"] = 5`, `counts["a"]++` a `inc(mut counts["a"])` zapíšou do kolekce s jedním vyhledáním (jako Rust). `x := counts["a"]` je kopie. Čtení `counts["a"]` v `counts["a"] += 1` jde také přes `indexMut`.
- Přes obal (`Box`, strážce `Mutex`, typ s `Deref`) se použije indexer hodnoty uvnitř: `g["a"] += 1`. `index` / `indexMut` se používají jen přes `[ ]`.
- Indexery mají přednost před `Sliceable`: typ, který má obojí, použije pro `[ ]` indexery.

**Metody sliců** (jako Rustí `[T]`), napsané jednou v `std/core.fl` jako `impl<T> T[]`:

| Metoda | Význam |
|---|---|
| `isEmpty()` | zda nemá žádné prvky (délka je vlastnost `.len`) |
| `first()`, `last()`, `firstMut()`, `lastMut()` → `Option<T>` | výpůjčka prvku, `None` když je prázdný |
| `get(i)` → `Option<T>`, `getMut(i)` → `Option<&mut T>` | prvek, `None` mimo slice |
| `get(a..<b)` → `Option<T[]>`, `getMut(a..<b)` → `Option<&mut T[]>` | část (jakýkoli druh rozsahu), `None` mimo slice |
| `swap(a, b)`, `reverse()` | změní pořadí na místě |
| `contains(v)`, `indexOf(v)` → `Option<usize>` | hledání (když je `T` `Equatable`) |

Má je i pole (`[3, 1].first()`: jako v Rustu se metoda hledá na samotném typu, pak přes `Deref` a pole nakonec jako slice všech svých prvků). A každý typ, jehož `Deref` vede na slice: `List` z obou knihoven i vaše vlastní:

```
struct Bag { List<i32> items; }
impl Deref for Bag { type Target = i32[]; i32[] fn deref(this) { return this.items.slice(); } }
impl DerefMut for Bag { mut i32[] fn derefMut(mut this) { return this.items[0..$]; } }
// bag.first(), bag.get(1..<3), bag.reverse()
```

Samotný `Sliceable` dá `x[i]` a `foreach`, ne tyto metody. `get` je trait `SliceGet<R>` s implem pro `usize` a pro každý druh rozsahu. `Option<T[]>` drží výpůjčku: dokud se používá, zdroj se nesmí změnit.

**`Sliceable` a `Iterable`** dovolí používat strukturu programu jako pole. `slice()` vrátí prvky jako slice vlastních dat struktury (`return this.items[0..<this.count];`); kompilátor pak bere `list[i] = v` jako změnu samotného `list` (takže `list` musí být `mut`) a `list[i]` se kontroluje proti délce slicu. `iter()` smí vytvořit novou hodnotu (např. `List` prvků `Setu`). Obojí funguje jen pro konkrétní typy; `where T : Sliceable` v generickém kódu zatím `[ ]` nedává – místo toho použijte parametr `T[]`.

---

### 16.8 Generické enumy

Enum může mít typové parametry jako struktura; jeho varianty je používají:

```
enum Tree<T> where T : Printable {
    Leaf(T),
    Pair(T, T),
    Node { T value, i32 depth },
    Empty,
}

t := Tree::Leaf(3);                 // Tree<i32>, zjištěno z dat
Tree<string> p = Tree::Pair("a", "b");
e := Tree<f64>::Empty;              // bez dat: argumenty se napíšou (nebo se vezmou z místa, kam hodnota jde)
```

- Argumenty se zjistí z dat varianty, potom z místa, kam hodnota jde (návratový typ, proměnná s typem, parametr); jinak se napíšou za jméno enumu: `Tree<f64>::Empty`, `Option<i32>::None`. Samotné `Tree` jako typ je chyba.
- Omezení (`where`) se kontrolují při každém použití, jako u struktur.
- Kopírovat, nebo přesouvat: jako u negenerického enumu (bez dat se kopíruje, s daty se přesouvá; `copy enum Pair<T> where T : Copy`). Jen vestavěný `Option<T>` se kopíruje automaticky, když se kopíruje `T` (jako `Result`).
- Zatím jen typové parametry (žádné číselné jako `usize N`). Varianta nesmí obsahovat svůj vlastní enum, ani s jinými argumenty (`W(Wrap<Option<T>>)` uvnitř `enum Wrap<T>` by se vnořovalo donekonečna).

### 16.9 Variadické funkce

Funkce může brát **libovolný počet hodnot různých typů** (jako variadické šablony v D). `<Args...>` deklaruje balík typů, `Args... args` (poslední parametr) vezme všechny hodnoty za pevnými parametry; `where Args : Printable` platí pro každou z nich:

```
void fn log<Args...>(Args... args) where Args : Printable {
    print("{0}", args.len);                  // kolik hodnot (usize, známé při překladu)
    foreach (a in args) {             // rozvine se: tělo jednou pro každou hodnotu, s jejím typem
        print(" ");
        print("{0}", a);
    }
    println("");
}
void fn both<Args...>(string head, Args... args) where Args : Printable {
    print("{0}", head);
    log(args...);                     // předá všechny hodnoty dál
}

log("x =", x, 2.5, true);             // Args = (string, i32, f64, bool), odvodí se z hodnot
log();                                // žádné hodnoty: cyklus proběhne 0krát
```

- Tělo se kontroluje **jednou** (jako jiný generický kód): uvnitř `foreach` má hodnota typ `Args`, který umí, co říká `where`. Jiné použití `args` než `foreach (a in args)`, `args.len` a `f(args...)` je chyba (hodnoty mají různé typy).
- `args...` musí být jediná hodnota za pevnými argumenty volání; volaná funkce musí být také variadická a její `where` musí plynout z `where` balíku.
- **Vlastnictví**: `Args... args` půjčí každou hodnotu ke čtení (čísla se kopírují); `mut Args... args` půjčí každou ke změně (volání `f(mut a, mut b)`, `foreach (mut a in args) { a = ...; }`, předání `f(mut args...)`). Balíky `own` zatím nejsou.
- `break` opustí celý cyklus, `continue` pokračuje další hodnotou.
- Každý seznam typů dostane vlastní přeloženou kopii (`log<string, i32>`), jako jiný generický kód. Ručně zadané typy (`log<i32>(...)`) zatím nejsou; v jedné funkci jeden balík.
- Variadické mohou být i **metody**, také v traitech: `void fn format<Args...>(mut this, const string fmt, Args... args);` (volá se `out.format("{0}", x)`), a funkce bez `this` (`string::format("{0}", x)`). `impl` traitu dá své funkce i vestavěnému typu a volají se jménem typu jako v Rustu: `impl Format for string` → `string::format(...)`, `impl Default for i32` → `i32::default()`.
- **Rychlost**: `print`/`println` zapisují řádek do bufferu svého vlákna, který zůstává od řádku k řádku (paměť se alokuje jen pro první a pro delší řádky), a na standardní výstup ho dají jedním zápisem; čísla se zapisují jako číslice rovnou do bufferu.
- Je to **odchylka od Rustu** (odsouhlasená): Rust variadické funkce nemá (`println!` je tam makro).
- Takto jsou ve standardní knihovně napsané `print`, `println`, `out.format` a `string::format` (`std/console.fl`, `std/fmt.fl`, `std/heap.fl`), s formátovacím textem `const string` kontrolovaným blokem `const { }` (§5.2), takže program si může napsat vlastní funkce stejného druhu:

```
pub void fn println<Args...>(const string fmt, Args... args) {
    checkArgs(fmt, args...);   // blok `const { }` pro text i typy hodnot: špatný text = chyba překladu u volání
    unsafe {
        mut w := own writerNew();
        writeFormat(mut w, fmt, args...);
        writerPrint(own w, true);
    }
}
```

### 16.11 Dotaz na typ: `if const (T : Trait)`

Generický kód se může zeptat, jestli typový parametr má trait. Odpověď je známá při překladu a pro každý typ se přeloží jen vybraný blok:

```
void fn show<T>(T x) {
    if const (T : Printable) { println("{0}", x); }         // tady `T` má `Printable`
    else if const (T : Debug) { println("{0:?}", x); }      // tady `T` má `Debug`
    else { println("(není co ukázat)"); }
}
```

- V prvním bloku má typový parametr dotázané traity (`if const (T : A, B)` se ptá na oba), jako by byly ve `where`; jinde ne. Všechny bloky se kontrolují jednou, jako jiný generický kód, ne znovu pro každý typ.
- Ptá se na typový parametr funkce nebo jejího `impl`, také na parametr balíku: ve `foreach (a in args)` se `if const (Args : Debug)` ptá na typ hodnoty `a`.
- **V bloku `const { }`** (§5.2) kontroluje typy u volání. `foreach (a in args)` tam prochází typy hodnot; samotné `a` použít nejde, hodnoty jsou známé až za běhu:

```
void fn save<Args...>(Args... args) {
    const {
        foreach (a in args) {
            if const (Args : Hash) { } else { panic("every value must have `Hash`"); }
        }
    }
    ...
}
```

- Nesplněná kontrola je chyba u hodnoty ve volání, s typem a traitem, který mu chybí. Takto `println` hlásí, že `{0}` potřebuje `Printable` a `{0:?}` potřebuje `Debug`.
- Ptát se jde na trait, který typy dostávají přes `impl` a který nemá typové argumenty ani přidružené typy; na `Copy`, `Clone`, `Enum`, `Send`, `Sync`, `Fn`... se (zatím) ptát nejde.
- Je to **odchylka od Rustu** (odsouhlasená): stabilní Rust takový dotaz nemá (jen nedokončenou `specialization`).

---

### 16.10 Generovaný kód: `#[derive(...)]`

`#[derive(Jmeno, ...)]` před structem nebo enumem přidá kód, který napíše **generátor**, jako derive makra v Rustu. Generátor je obyčejná funkce ve Flintu a napsat ho může každý; std má `Serialize` a `Deserialize` (§17.16).

```
// describe.fl
pub trait Describe { own String fn describe(this); }

// gen.fl
use std::procMacro::{TokenStream, Error, parseStruct};

#[deriveMacro(Describe, attributes(describe))]
pub own TokenStream fn deriveDescribe(TokenStream input) {
    match (expand(input)) {
        Ok(code) => { return code; }
        Err(e) => { return e.toCompileError(); }
    }
}

own Result<TokenStream, Error> fn expand(TokenStream input) {
    s := try parseStruct(input);
    mut body := own TokenStream::new();
    foreach (f in s.fields) {
        body.add(quote { out.append(#(f.name.asStr())); out.append(" "); });
    }
    return Ok(own quote {
        impl ::describe::Describe for #(s.name) {
            own String fn describe(this) {
                mut out := own String::new();
                #(body)
                return out;
            }
        }
    });
}

// main.fl
use describe::Describe;
use gen::Describe;

#[derive(Describe)]
struct Point { i32 x; i32 y; }

void fn main() { println("{0}", Point { x = 1, y = 2 }.describe()); }    // x y
```

- `#[deriveMacro(Jmeno)]` stojí před `pub own TokenStream fn f(TokenStream input)`. Program, který generátor používá, si `Jmeno` přinese přes `use`; trait stejného jména může být přinesený vedle něj. Generátor dostane tokeny structu nebo enumu a vrátí kód, který se přidá za něj. Umí jen přidat kód, typ nezmění.
- Běží v interpretu během překladu programu a smí všechno, co program (jako v Rustu); co vypíše, jde na stderr. Musí být v jiném souboru než jeho použití (stačí obyčejný modul, Rust chce zvláštní crate). Panika v něm je chyba u `derive`.
- `attributes(describe)` vyjmenuje atributy, které čte: `#[describe(...)]` na typu, jeho polích a variantách. Jiný atribut je chyba (*"unknown attribute `descibe`"*).
- `std::procMacro` má tokeny (`TokenStream`, `TokenTree`, `Ident`, `Literal`, `Punct`, `Group`, `Span`), `parseStruct`, `parseEnum`, `parseItem` pro čtení typu (`StructDef`, `EnumDef`, `Field`, `Variant`, `Generics` s lifetimy a typovými parametry, `Attribute` s `metas()`) a `Parser` pro vlastní syntaxi. V Rustu jsou to crates `proc_macro`, `syn` a `quote`.
- `quote { ... }` je `TokenStream` s kódem ve složených závorkách. `#(hodnota)` do něj vloží hodnotu: jakýkoli typ s traitem `ToTokens` (tokeny, jména, texty a čísla jako literály, `Option`, `List`). Vlastní význam má jen `#` s kulatou závorkou.
- Jména v přidaném kódu znamenají to, co znamenají v souboru s `derive`. Pro všechno ostatní pište cestu od začátku, `::describe::Describe`, `::std::heap::List`; takové celé cesty fungují v každém kódu a nepotřebují `use`.
- `compileError("text");` v přidaném kódu (to vyrábí `Error.toCompileError()`) je chyba s tímto textem. Její místo, i místo každé jiné chyby v přidaném kódu, je místo tokenu, ze kterého vznikla: pole, jehož typ nemá trait, se hlásí u toho pole.
- **Generátory ze std** (jako v Rustu; nepotřebují `use`, má je i program s `#![noStd]` a `--no-heap`, běží totiž jen při překladu):

| `#[derive(...)]` | Přidá |
|---|---|
| `Equatable` | `==`: všechna pole se rovnají; u výčtů stejná varianta se stejnými daty |
| `Comparable` | `<`...: podle polí v jejich pořadí, rozhoduje první rozdíl; výčty podle pořadí variant (výčet bez dat podle svých čísel, jako v Rustu), pak podle dat |
| `Hash` | předá `Hasher`u variantu a všechna pole; patří k odvozenému `==` |
| `Default` | každé pole dostane svou výchozí hodnotu; výčet potřebuje `#[default]` před jednou variantou bez dat (`} = Unknown;` z §9.4 je něco jiného, slouží přetypování) |
| `Clone` | `copy()` každého pole. Typy bez `Drop` mají `Clone` samy; je pro ty, které `Drop` mají |
| `Debug` | text pro `{0:?}`: `Person { id = 1, name = "Eva" }`, `Circle(2.0)`, `Rect { w = 1.0, h = 2.0 }` |

  Každé pole musí trait mít (jinak chyba u pole) a pro každý typový parametr se přidá `where T : Trait`, jako v Rustu. U pole `&'a T` se počítá hodnota za ním. Pro `Printable` derive není: text pro uživatele se píše ručně, jako `Display` v Rustu. Pole varianty se nesmí jmenovat jako funkce v souboru (omezení vzorů). `Comparable` dvou hodnot s NaN dá 0 (`compare` neumí „nejde porovnat“).

## 17. Moduly a standardní knihovna

### 17.1 Soubor je modul

Každý soubor `.fl` je **modul**; složka moduly seskupuje. Nejsou žádné deklarace `mod` ani hlavičkové soubory: deklarace se píše jednou a ostatní soubory si ji přinesou pomocí `use`.

```
moje-hra/
    main.fl              program (hlavní soubor s `main`)
    shapes.fl            modul `shapes`
    geometry/
        vector.fl        modul `geometry::vector`
```

- Cesty k modulům se píšou s `::` a začínají ve **složce hlavního souboru** (složka projektu), ať je `use` v kterémkoli souboru: `use geometry::vector;` znamená `geometry/vector.fl` i uvnitř `shapes.fl`.
- Cesty začínající `std.` míří do **standardní knihovny** (§17.5).
- Hlavní soubor není modul: jiné soubory ho nemůžou použít přes `use`.
- Moduly se můžou používat navzájem (`a.fl` používá `b.fl` a `b.fl` používá `a.fl`); žádné pořadí se nehlídá.

### 17.2 `use`

`use` se píše na nejvyšší úrovni souboru (obvykle na začátku). Zpřístupní jména **jen v tom souboru**.

```
use shapes;                        // celý modul: shapes::Circle, shapes::square(2.0)
use geometry::vector::Vec2;          // jedna věc: pak jen `Vec2`
use std::math::{min, max};           // víc věcí z jednoho modulu
use std::math::{max as biggest};     // věc pod jiným jménem
use std::math as m;                 // modul pod kratším jménem: m::sqrt(2.0)
```

- Po `use shapes;` se věci píšou se jménem modulu a `::`, stejně jako funkce typů (§9.3): `shapes::Circle c = ...`, `own shapes::Circle::new(...)`, `shapes::Kind::Round`, `shapes::PI`.
- `use a::b;` načte modul `a/b.fl`, pokud existuje; jinak přinese věc `b` z modulu `a.fl`.
- Jméno přinesené přes `use` nesmí být v tomtéž souboru deklarované a dvě `use` nesmí přinést stejné jméno (jedno přejmenuj přes `as`). Jménem modulu (`shapes`, `m`) se v tom souboru nesmí jmenovat proměnná.
- Lokální proměnná nebo parametr zakryje jméno přinesené přes `use`.
- `use std::math::*;` přinese všechna `pub` jména modulu (i ta, která předává dál). Vlastní deklarace souboru a jeho další `use` mají před jmény z `*` přednost.
- `pub use` předává jména dál: `geo.fl` s `pub use geo::shapes::{Point, len as size};` a `pub use geo::units::*;` dovolí jiným souborům psát `use geo::Point;`, `use geo::*;` nebo `geo::size(p)`. Soukromá položka zůstane soukromá. `pub use` celého modulu (`pub use geo::shapes;`) a `pub use c "..."` nejdou.
- **Nepoužité `use`**: jméno, které v souboru nic nepotřebuje, je varování (*"unused `use`: `std::fs`"*), jako `unused_imports` v Rustu; program se přesto spustí. `flint check` a `flint run` ukážou varování všech souborů projektu, editor ta z otevřeného souboru; `std` se vynechává.
  - Trait se počítá jako použitý, když soubor volá některou jeho metodu, i když jeho jméno nenapíše, jako v Rustu. (Flint tu metodu najde i bez `use`.)
  - Počítají se i jména v kódu, který přidá `#[derive(...)]`, a sám generátor.
  - `pub use` je pro jiné soubory, takže se nehlásí nikdy.
  - `use` také přidá soubor do programu, jako `mod` v Rustu. Když ho nepřidá nic jiného a soubor dělá něco beze jména (`impl` pro typ odjinud, jehož metoda se volá, funkce pro C, `#[panicHandler]`, testy), je `use` potřeba.
  - `flint run` a `flint build` testy vynechávají (§18.6), takže tam se `use` jen pro testy hlásí, jako v Rustu. Napiš před něj `#[cfg(test)]` (§5.6); varování to poradí.
- **Prelude**: každý soubor vidí jména `std::prelude` (`std/prelude.fl`), jako by začínal `use std::prelude::*;`. Je to obyčejný Flint: `pub use std::core::*;` (`std/core.fl`: traity, `drop`, `WriteFormat`, `Ordering`...), `pub use std::heap::{String, Format};` a `pub use std::console::{print, println, eprint, eprintln};`. S `--no-heap` je prelude `std::preludeNoHeap` (`std::core` a `print`/`println`, bez `String`/`string::format`); v modulu `#![noStd]` je to `std::core` (bez výpisu).

### 17.3 `pub`

Všechno je **soukromé pro svůj soubor**, dokud to není označené `pub`:

```
pub struct Circle {            // typ smí používat i jiné soubory ...
    Vec2 middle;               // ... ale tahle pole ne
    f64 radius;
}

pub struct Rect {
    pub Vec2 size;             // pub pole: jiné soubory ho smí číst, měnit i nastavit
}

impl Circle {
    pub own Circle fn new(Vec2 middle, f64 radius) {   // volatelná odjinud
        return Circle { middle = middle, radius = radius };
    }
    f64 fn secret(this) { return this.radius; }         // jen v tomto souboru
}

pub i32 fn area(...) { ... }
pub enum Kind { Round, Square }   // varianty jsou veřejné s ním
pub trait Shape { ... }           // metody jsou veřejné s ním
pub type Score = i32;
pub const f64 PI = 3.14159;
i32 fn helper() { ... }           // soukromá
```

- `pub` se píše před deklarace na nejvyšší úrovni (funkce, struktury, enumy, traity, aliasy typů, globální proměnné), před pole struktur a před metody `impl Typ`.
- Strukturu se soukromým polem nejde v jiném souboru vytvořit zápisem `Jméno { ... }`; vytvoří ji `pub` funkce jejího typu (jako `Circle::new`).
- Metody traitu (`impl Printable for Vec2`) jsou veřejné s traitem; `pub` se u nich nepíše. Ani před samotné `impl` se `pub` nepíše.
- Metody (`impl Typ`) jde přidat jen v souboru, kde je typ deklarovaný. `impl Trait for Typ` smí být v kterémkoli souboru.
- Chyby jmenují věc i soubor: `field 'radius' of 'shapes::Circle' is private` – `mark it pub in shapes.fl`.

### 17.4 Jména ve zprávách

Uvnitř kompilátoru má věc z modulu celé jméno: `shapes::Circle`, `std::math::max`. Chybové hlášky ho používají, takže je vždy jasné, ze kterého souboru jméno pochází.

### 17.5 Standardní knihovna `std`

Standardní knihovna je složka `std/` s obyčejnými soubory `.fl` napsanými ve Flintu. Kompilátor ji najde v proměnné prostředí `FLINT_STD`, nebo jako složku `std` vedle programu `flint` či v některé složce nad ním (takže `target/debug/flint` najde `std` svého projektu).

Základní funkce zůstávají **vestavěné** a nepotřebují `use`: `panic`, `toString`, `T::parse`, `Result`, `Option`, `copy`. Přes prelude `std::prelude` (§17.2) vidí každý soubor vestavěné traity, `print`/`println` (`std::console`), `out.format` (trait `WriteFormat` ze `std::fmt`), typ `String` a `string::format` (trait `Format`) z `std::heap` (§4.5; ne s `--no-heap`) a funkci `drop(own x)` z `std::mem` (`std/mem.fl`, ukončí hodnotu hned, §16.7). Soubor, který deklaruje vlastní `drop`, `String`, `println`..., používá ten svůj.

`std::math` (`std/math.fl`):

| Položka | Význam |
|---|---|
| `PI`, `E` | konstanty (`const f64`) |

Všechny funkce `std::math` jsou `const fn`, takže je jde použít v hodnotách `const` a `static`.

| Funkce | Význam |
|---|---|
| `max(a, b)`, `min(a, b)` | větší / menší hodnota, pro každý typ s `Comparable` |
| `clamp(x, lo, hi)` | `x` udržené mezi `lo` a `hi` (`Comparable`) |
| `abs(i32)`, `abs64(i64)`, `absF(f64)` | absolutní hodnota |
| `sign(i32)` | -1, 0 nebo 1 |
| `pow(i64 base, i32 exp)` | celočíselná mocnina |
| `gcd(i64, i64)` | největší společný dělitel |
| `sqrt(f64)` | odmocnina |

`std::heapless` (`std/heapless.fl`): `List<T, N>`, `Set<E>`, `String<N>` bez haldy, kapitola 17.6. `std::heap` (`std/heap.fl`): `Box<T>`, `List<T>`, `String` na haldě, kapitola 17.7. `std::sync` (`std/sync.fl`): `Atomic<T>`, `Mutex<T>`, `OnceLock<T>`, `LazyLock<T>`, hodnoty, které se smějí měnit ve `static`, `Arc<T>` a `Condvar`, kapitola 17.8. `std::thread` (`std/thread.fl`): `spawn`, `JoinHandle`, a `std::sync::mpsc`: kanály, kapitola 17.9. `std::panic` (`std/panic.fl`): `catchUnwind`, kapitola 14.4. (Starý `std::collections` dá chybu, která řekne, kam se jeho typy přesunuly.)

**Terminál, čas, náhodná čísla** (pro konzolové programy a hry):

| Modul | Funkce |
|---|---|
| `std::term` | `start()` (klávesy bez Enteru a bez vypisování, skrytý kurzor; na Windows zapne ANSI barvy a UTF-8), `stop()` (stane se i samo na konci programu, po chybě nebo Ctrl+C), `readKey()` → `Key` (nikdy nečeká: `Key::None`, `Up`, `Down`, `Left`, `Right`, `Enter`, `Escape`, `Space`, `Backspace`, `Tab`, `Char(u8)`), `clear()`, `moveTo(col, row)` (od 0), `write(text)` (bez nového řádku), `flush()`, `color(fg, bg)` s `Color::Default`, `Black` … `White`, `Gray`, `BrightRed` … `BrightWhite`, `resetColor()`, `showCursor(bool)` |
| `std::time` | `sleep(ms)`, `now()` → `i64` milisekundy hodin, které nikdy nejdou zpět; `Duration`, `SystemTime`, `UNIX_EPOCH` (§17.12) |
| `std::hash` | `Hash`, `Hasher`, `DefaultHasher` (SipHash-1-3, jako Rust) (§17.13) |
| `std::env` | `args()`, `var(name)`, `vars()`, `setVar`, `removeVar`; `std::env::consts`: `OS` (§17.11) |
| `std::net` | `TcpStream`, `TcpListener`, `UdpSocket`, IP adresy a adresy socketů (§17.15) |
| `std::random` | `below(n)` → `0 .. n-1`, `between(lo, hi)` (obě včetně), `chance()` → `bool`, `seed(i64)` (pokaždé stejná čísla; bez něj se začíná od hodin). Park–Miller, napsaný ve Flintu; ne pro kryptografii |

`std::term` a `std::time` jsou tenké funkce ve Flintu nad **funkcemi runtime**: standardní knihovna je deklaruje jako `extern "C" … fn flint_term_…;` a volá je v `unsafe`, takže uživatelský kód `unsafe` nepotřebuje. Nativní programy je mají z C runtime (`flint_rt.c`: termios na Linuxu/macOS, `_kbhit`/`_getch`/`Sleep` a režim VT na Windows), interpret má stejné funkce v Rustu. Jen C funkce deklarované v `std` smějí brát `string` (C dostane `const char *p, int64_t n`).

**Vlákna v runtime** (základ `std::thread`, §17.9): C runtime má `u64 flint_thread_spawn(start, arg)` (spustí vlákno OS, které zavolá `start(arg)`; 0, když se nespustilo), `flint_thread_join(handle)` (počká na konec vlákna a uvolní handle), `flint_thread_detach(handle)` (vlákno běží dál samo, handle se uvolní), `flint_thread_yield()`, `flint_thread_id()`, `flint_thread_panicking()` (jestli vlákno uklízí po panice) a pro čekání `flint_thread_wait(p, expected, ms)` (spí, dokud je `u32` na adrese `p` rovno `expected`, `ms < 0`: bez omezení) a `flint_thread_wake(p, all)` (WaitOnAddress na Windows, futex na Linuxu, `__ulock` na macOS); pthreads na Linuxu/macOS (programy se linkují s `-pthread`), `CreateThread` na Windows. Jako každou C funkci je může deklarovat a volat kdokoli, se startovní funkcí `extern "C"` (§18.2). Interpret je má všechny taky, pro každý program, který je deklaruje. **Kam jde text vlákna:** `flint_capture_new()` vytvoří záznam, `flint_capture_set(c)` do něj místo na standardní výstup pošle, co toto vlákno vypisuje (`print`, `eprint`, zprávy `panic`), a vrátí dřívější záznam (null: žádný; nastavením null to skončí), vlákna spuštěná od té chvíle píšou tamtéž, `flint_capture_text(c, buf, cap)` zkopíruje text a vrátí jeho délku, `flint_capture_free(c)` záznam uvolní. Používá je `flint test` a smí je použít každý program.

```
extern "C" u64 fn flint_thread_spawn(extern "C" void fn(*mut void) start, *mut void arg);
extern "C" void fn flint_thread_join(u64 handle);

static Atomic<i32> HITS = own Atomic::new(0);

extern "C" void fn work(*mut void arg) { HITS += 1; }

void fn main() {
    unsafe {
        h := flint_thread_spawn(work, ptr::nullMut());
        flint_thread_join(h);
    }
    println("{0}", HITS.load(Ordering::SeqCst));     // 1
}
```

### 17.6 Typy bez haldy: `std::heapless`

```
use std::heapless::{List, Set, String};
```

Tyto typy jsou obyčejný kód ve Flintu (`std/heapless.fl`) uložený **přímo na místě** jako pole: na zásobníku, ve struktuře nebo v globální proměnné. Nic se nealokuje, nic neroste – hodí se i pro ta nejmenší zařízení a pro `--no-heap` (jako Rustí `heapless`). `std::heap` (§17.7) má typy se **stejnými jmény a metodami**, které rostou na haldě; přepnout program mezi nimi znamená změnit `use` a kapacity v typech.

**`List<T, N>`** – nejvýš `N` hodnot typu `T`; délka se mění, kapacita nikdy. Uvnitř je `MaybeUninit<T[N]>` (§15.7) a počet: kopírují a uklízejí se jen hodnoty, které v něm opravdu jsou.

```
mut List<i32, 16> temps = own List::new();       // prázdný (nová hodnota, proto `own`)
list := own List<i32, 8>::of([3, 1, 4]);          // s kopiemi hodnot
temps.push(21);                                  // plný seznam zastaví program (panic)
match (temps.tryPush(5)) { Ok(_) => { } Err(v) => { println("plno"); } }   // nebo vrátí hodnotu
temps[0] = 22; temps[$] += 1;                    // jako pole; index se kontroluje proti délce
println("{0}", temps.len());                              // počet hodnot
foreach (mut t in temps) { t -= 20; }
println("{0}", total(temps));                             // předání tam, kde se čeká `i32[]`
part := temps[1..$];                             // slice
```

| Funkce | Význam |
|---|---|
| `List<T, N>::new()`, `List<T, N>::of(T[] values)` | prázdný seznam / seznam s kopiemi hodnot (víc než `N` hodnot: panic). Obě dávají novou hodnotu: `own` |
| `len()`, `capacity()`, `isEmpty()`, `isFull()` | velikosti |
| `push(own T v)` | přidá na konec; plný seznam: panic |
| `tryPush(own T v)` → `Result<void, T>` | přidá na konec; když je plno, `v` se vrátí v `Err` |
| `pop()` → `Option<T>` | vyjme poslední hodnotu |
| `insert(i32 i, own T v)`, `tryInsert(i32 i, own T v)` → `Result<void, T>` | vloží `v` na `i` (0 až `len()`), zbytek se posune; plno: panic / `Err(v)` |
| `remove(i32 i)` → `T` | vyjme hodnotu na `i`, zbytek se posune zpět (index mimo: panic) |
| `clear()` | odstraní všechny hodnoty |
| `first()`, `get(i)`, `get(a..b)`, `swap(a, b)`, `reverse()`, `contains(v)`… | metody sliců (§16.7), přes `Deref` |
| `l[i]`, `l[$]`, `l[a..b]`, `foreach`, `T[]` | přes `Sliceable` (§16.7) |

Seznam je přesouvací typ (jako struktura): `b := a` půjčuje, `own a` ho předá, `own a.copy()` ho zkopíruje. Jde vypsat (`[1, 2, 3]`) a porovnat `==`, když to jde s `T`.

**`Set<E>`** – množina variant enumu bez dat (`E : Enum`), uložená jako bity jednoho `u64` jako pascalské `set of`: nejvýš 64 variant. Je to kopírovací typ.

```
enum Day { Mon, Tue, Wed, Thu, Fri, Sat, Sun }
weekend := Set::of([Day::Sat, Day::Sun]);          // Set<Day>
mut Set<Day> gym = Set::new();
gym.add(Day::Mon);
println("{0}", weekend.has(Day::Sun));                    // true
println("{0}", weekend.complement());                    // {Mon, Tue, Wed, Thu, Fri}
foreach (d in gym.union(weekend)) { println("{0}", d); }  // v pořadí deklarace
```

| Funkce | Význam |
|---|---|
| `Set<E>::new()`, `Set<E>::all()`, `Set::of(E[] values)` | prázdná / všechny varianty / tyto varianty |
| `add(E)`, `remove(E)`, `has(E)` | změna a dotaz |
| `count()`, `isEmpty()` | počet variant v množině |
| `union(s)`, `intersect(s)`, `without(s)`, `complement()`, `isSubsetOf(s)` | množinové operace (nové množiny) |
| `foreach (v in set)`, `print`, `==` | přes `Iterable`, `Printable` (`{Sat, Sun}`), `Equatable` |

**`String<N>`** – text o nejvýš `N` bajtech (UTF-8), uložený na místě jako `u8[N]` a délka. Je to přesouvací typ jako struktura.

```
mut String<16> name = own String::from("Jan");   // delší text než N: panic (`tryFrom` vrátí Result)
name.append("ek");                               // nevejde se: panic
println("{0}", name.tryAppend("...").isErr());            // nebo Result, nic se nezmění
greet(name);                                     // půjčí se tam, kde se čte `string`
```

| Funkce | Význam |
|---|---|
| `String<N>::new()`, `String<N>::from(string)`, `String<N>::tryFrom(string)` → `Result<String<N>, string>` | prázdný / s kopií textu |
| `append(string)`, `tryAppend(string)` → `Result<void, string>` | přidá text na konec |
| `len()`, `capacity()`, `isEmpty()`, `isFull()`, `clear()` | velikosti v bajtech; smazání textu |
| `print`, `==`, `string::format` | `Printable`, `Equatable` |

### 17.7 Halda: `std::heap`

```
use std::heap::{Box, List};     // `String` je importovaný do každého souboru už sám
```

Jazyk sám nemá `new` a sám nikdy nealokuje (jako Rust): data na haldě vznikají přes tyto typy knihovny. Jsou napsané v obyčejném Flintu nad `std::alloc` (§15.10), takže si program může napsat další podobné. Každá hodnota na haldě má právě jednoho vlastníka, řídí se běžnými pravidly vlastnictví a výpůjček (kapitoly 6 a 7) a její paměť se **uvolní automaticky, když vlastník skončí** (trait `Drop`, §16.7) – žádný garbage collector, žádné `free`, v bezpečném kódu žádné úniky.

**Vypnutí haldy.** `flint run --no-heap` / `flint check --no-heap` (ve VS Code nastavení `flint.noHeap`) udělá z `use std::heap` chybu a `String` se neimportuje, takže `toString()`, `string::format` a `+` na textu jsou také chyby (§4.5); program pro zařízení bez haldy ji nemůže použít omylem. `std::heapless` (§17.6) je k dispozici vždy. **[OTEVŘENÉ]** později nastavení v projektovém souboru.

**`Box<T>`** – jedna hodnota na haldě. Je potřeba pro rekurzivní typy:

```
enum Expr {
    Num(i32),
    Add(Box<Expr>, Box<Expr>),
}
e := Expr::Add(own Box::new(Expr::Num(2)), own Box::new(Expr::Num(3)));
i32 fn eval(Expr e) {
    match (e) {
        Expr::Num(n) => { return n; }
        Expr::Add(a, b) => { return eval(a.get()) + eval(b.get()); }
    }
}
```

| Funkce | Význam |
|---|---|
| `Box<T>::new(own T v)`, `Box<T>::tryNew(own T v)` → `Result<Box<T>, T>` | přesune `v` na haldu (plná halda: panic / `Err(v)`) |
| `get()` → `T` (výpůjčka), `getMut()` → `&mut T` | hodnota: `b.get().x`, `v := b.getMut(); v.x = 5;`, `*b.getMut() = own v;` |
| `set(own T v)` | vloží novou hodnotu, stará se uklidí |
| `take()` (`own this`) → `T` | vyjme hodnotu, paměť se uvolní |
| `print`, `==`, `own b.copy()` | když je `T` `Printable` / `Equatable` / `Clone`; kopie dostane vlastní paměť na haldě |

Pole a metody hodnoty jde používat přímo na `Box` (automatická dereference, §16.7): `b.x`, `b.x = 5`, `b.heal(3)`. `get()` / `getMut()` dají celou hodnotu (např. pro předání funkci).

**`List<T>`** – seznam, který roste na haldě (Rustí `Vec`). Má metody seznamu bez haldy `List<T, N>` (§17.6) – `push` a `insert` zastaví program jen při plné haldě – a navíc `withCapacity(n)`; `capacity()` roste (4, 8, 16, ...). `new()` nic nealokuje až do první hodnoty; je to `const fn`, takže funguje `static Mutex<List<i32>> LOG = own Mutex::new(own List<i32>::new());` (i v interpretu). Dokud je část seznamu půjčená (`s := l[0..1]`), seznam se nedá měnit – růst by jeho hodnoty přesunul.

Další metody `List` (jako Rustí `Vec`): `swapRemove(i)` (na místo přijde poslední hodnota, rychlé), `truncate(len)`, `extend(own items)` (přidá vše, co jde projít: iterátor, rozsah, jiný seznam; místo si zabere najednou), `extendFromSlice(s)` (přidá kopie prvků slicu), `intoIter()` (`own this`, hodnoty jedna po druhé), `drain(rozsah)` (vyjme část seznamu a vydává její hodnoty; dokud `drain` běží, je seznam zamčený, a zmizí celá část, i když cyklus skončí dřív). `==` porovná seznam se seznamem, slicem i polem (`list == [1, 2]`). Metody sliců (`first()`, `get(i)`, `get(a..b)`, `swap(a, b)`, `reverse()`, `contains(v)`…, §16.7) fungují přes `impl Deref for List<T>` s `Target = T[]`.

**`HashMap<K, V>`** a **`HashSet<T>`** – jako v Rustu (`use std::heap::{HashMap, HashSet};`). Klíče potřebují `Hash` a `Equatable` (§17.13). Hodnoty leží jedna za druhou a najde je tabulka (otevřené adresování; každá mapa má vlastní klíče hashe).

| `HashMap<K, V>` | Význam |
|---|---|
| `new()`, `withCapacity(n)`, `len()`, `isEmpty()`, `clear()` | |
| `insert(own K key, own V value)` → `own Option<V>` | stará hodnota klíče, nebo `None` |
| `get(key)` → `Option<V>`, `getMut(key)` → `Option<&mut V>` | výpůjčka hodnoty |
| `containsKey(key)`, `remove(key)` → `own Option<V>`, `removeEntry(key)` → `own Option<KeyValue<K, V>>` | |
| `getOrInsert(own K key, own V value)` → `mut V` | hodnota; když klíč chybí, nejdřív se vloží `value` |
| `entry(own K key)` → `own Entry<K, V>` | místo klíče, viz níže |
| `map[key]` | hodnota; chybějící klíč = panic; `key` je libovolné `Q` s `K : Borrow<Q>` (`ages["Bob"]`) |
| `foreach (e in map)` | `e.key()`, `e.value` (`KeyValue<K, V>`) |
| `print`, `==` | `{Bob: 31, Ann: 27}`; stejné klíče se stejnými hodnotami |

`HashSet<T>`: `new()`, `withCapacity(n)`, `len()`, `isEmpty()`, `clear()`, `insert(own T v)` → `bool` (`false`, když tam byla; množina si nechá starou), `contains(v)`, `get(v)` → `Option<T>`, `remove(v)` → `bool`, `take(v)` → `own Option<T>`, `foreach`, `print` (`{a, b}`), `==`.

Hledání bere libovolné `Q`, jako které jde klíč vypůjčit (trait `Borrow<Q>` z std::core, jako Rust): `ages.get("Bob")` funguje na `HashMap<String, i32>`, protože `String` má `Borrow<string>` a hashuje se jako svůj text; každý typ je `Borrow` sám sebe. Rozdíly od Rustu: bez vlastního typového parametru hasheru (`HashMap<K, V, S>`), klíče hashe nejsou ze systému, procházení dává `KeyValue` místo `(&K, &V)`.

`map.entry(key)` (jako v Rustu) najde klíč jednou; mapa zůstává půjčená ke změně, dokud se entry používá. `Entry<K, V>` je `Occupied(OccupiedEntry)` nebo `Vacant(VacantEntry)`:

| | |
|---|---|
| `Entry` | `key()`, `orInsert(own V v)` → `&'a mut V`, `orDefault()` (s `V : Default`), `orInsertWith(make)` (`own V fn()`), `orInsertWithKey(make)` (`own V fn(K)`), `andModify(change)` (`void fn(mut V)`) → `own Entry` |
| `OccupiedEntry` | `key()`, `get()`, `getMut()` → `&mut V`, `intoMut()` → `&'a mut V`, `insert(own V v)` → `own V` (stará), `remove()` → `own V`, `removeEntry()` → `own KeyValue<K, V>` |
| `VacantEntry` | `key()`, `intoKey()` → `own K`, `insert(own V v)` → `&'a mut V` |

```
s := mut stats.entry(own name.copy()).orInsertWith(newStat);   // struktura: mění se přes `s`
s.count += 1;
*counts.entry(own word.copy()).orInsert(0) += 1;               // číslo: přes `*`
counts.entry(own word.copy()).andModify(inc).orInsert(1);      // `void fn inc(mut i32 n) { n += 1; }`
```

Rozdíly od Rustu: `removeEntry` dává `KeyValue` místo `(K, V)`.

**`String`** – text, který roste na haldě (Rustí `String`): `String::new()` (nic nealokuje, `const fn`), `String::withCapacity(n)`, `String::from(text)`, `append(text)`, `tryAppend(text)` → `Result<void, string>`, `len()` (bajty), `capacity()`, `isEmpty()`, `clear()`, `print`, `==`, `own s.copy()`. `String::fromUtf8(bytes)` → `Result<String, Utf8Error>` zkontroluje UTF-8 (`e.validUpTo()`, jako Rust).

**`string` a `String`** (§4.5). Vestavěný `string` je text, který se jen čte (literály, půjčený text), `String` je vlastní text. `String` jde předat každému parametru `string`, který **jen čte** (`void fn greet(string name)` vezme `"Eva"`, `String` i `String<16>`), takže funkce mají brát `string`. Nový text (`toString()`, `string::format`, `+`) je vždy `String`.

**Nedostatek paměti** zastaví program přes panic (jako Rust). Funkce `try...` (`Box::tryNew`, `tryPush`, `tryInsert`, `tryAppend`) místo toho vrátí `Result`.

**V interpretu** je halda simulovaná: blok na haldě je místo s hodnotami a interpret počítá alokace. Na konci programu ohlásí bloky, které se nikdy neuvolnily (`warning: memory leak: ...` na stderr; bezpečný kód nikdy neuniká).

```
flint run --heap-stats soubor.fl        vypíše alokace, uvolnění, zvětšení a nejvíc použitých bajtů
flint run --heap-limit 4096 soubor.fl   nejvýš 4096 bajtů (odhadnuté velikosti) – pro zkoušku nedostatku paměti
flint run --no-heap soubor.fl           std::heap nejde použít
```

### 17.8 Bezpečně sdílené hodnoty: `std::sync`

```
use std::sync::{Atomic, Ordering, Mutex, OnceLock, LazyLock};
```

Ne-`mut` `static` měnit nejde a `static mut` jen v `unsafe` (§5.3), protože obsluha přerušení nebo vlákno ho může použít ve stejnou chvíli. Typy z `std::sync` se dají měnit **přes výpůjčku jen pro čtení** (vnitřní měnitelnost, jako v Rustu): jejich metody berou `this` a samy zajistí, že je každá změna bezpečná. Proto mohou být v obyčejném `static` a měnit se bez `unsafe`:

```
static Atomic<u32> TICKS = own Atomic::new(0);
static Mutex<List<i32, 16>> LOG = own Mutex::new(own List<i32, 16>::new());
static OnceLock<Config> CONFIG = own OnceLock::new();

void fn onTimer() { TICKS++; }
```

Knihovna je **stejná pro všechny procesory**. Nativní překladač převede atomické operace na atomické instrukce LLVM; LLVM vybere instrukci procesoru (x86 `lock xadd`, ARM `ldrex/strex`, RISC-V `amoadd`), nebo, kde procesor žádnou nemá, volání funkce `__atomic_*` (v OS je dodá `compiler-rt` / `libatomic`). Každá metoda bere pořadí paměti jako poslední parametr, jako v Rustu (níže); operátory vždy používají `SeqCst` (sekvenčně konzistentní), nejjednodušší a nejbezpečnější pořadí.

**`Atomic<T>`** – jedna hodnota, která se vždy čte a mění celá, bez zámku (jako C++ `std::atomic<T>`, jeden generický typ). `T` musí být `Copy`.

| Metoda | Význam |
|---|---|
| `Atomic::new(v)` | nová hodnota (`const fn`, takže může být hodnotou `static`) |
| `load(o)`, `store(v, o)` | čtení, zápis |
| `swap(v, o)` → stará hodnota | zapíše a vrátí starou hodnotu |
| `compareExchange(expected, desired, o)` → `Result<T, T>` | zapíše `desired` jen když je hodnota `expected` (bit po bitu): `Ok(stará)`, jinak `Err(současná)` |
| `fetchAdd(v, o)`, `fetchSub(v, o)` → stará hodnota | jen čísla (`impl<T> Atomic<T> where T : Copy, Add<T>, Sub<T>`); celá čísla přetečou dokola |
| `fetchAnd(v, o)`, `fetchOr(v, o)`, `fetchXor(v, o)` → stará hodnota | jen celá čísla a `bool` (`where T : Copy, BitAnd<T>, BitOr<T>, BitXor<T>`) |
| `isLockFree()` | `true` pro číslo (do 64 bitů), `bool`, ukazatel nebo enum bez dat; jiné `T` (např. `copy struct`) se mění pod krátkým vnitřním zámkem runtime |

**Použití jako obyčejná hodnota** (jako v C++): `Atomic` implementuje `Get`, `Set`, `AddAssign`, `SubAssign`, `BitAndAssign`, `BitOrAssign`, `BitXorAssign` (každý se `SeqCst`) a `OneAccessPerStatement` (§16.7), takže `x := c`, `println("{0}", c)`, `c = 5`, `c += n`, `c -= n`, `c &= m`, `c |= m`, `c ^= m`, `c++;`, `c--;` jsou každé jedna atomická operace a tentýž `Atomic` dvakrát v jednom příkazu (`c = c + 1`, `c += c`) je chyba: jiné vlákno nebo přerušení ho může mezi tím změnit (klasická past C++). `*=`, `/=`, `%=`, `<<=`, `>>=` nejsou k dispozici (chybí `MulAssign`, `ShlAssign`...); na ně je `compareExchange`.

**Pořadí paměti.** Jako v Rustu má každá metoda kromě `isLockFree` poslední parametr `Ordering order` (`use std::sync::{Atomic, Ordering};`); je to obyčejný parametr, žádná výchozí hodnota není. Operátory (`x := c`, `c = 5`, `c += 1`, `c++`) vždy používají `SeqCst`; pro jiné pořadí se volá metoda.

```
DATA.store(42, Ordering::Relaxed);
READY.store(true, Ordering::Release);       // co se zapsalo předtím, se zveřejní
if (READY.load(Ordering::Acquire)) { ... }   // vidí vše zapsané před Release
```

| `Ordering` | Povoleno v |
|---|---|
| `Relaxed` | všech |
| `Acquire` | `load`, `swap`, `compareExchange`, `fetch...` (ne `store`) |
| `Release` | `store`, `swap`, `compareExchange`, `fetch...` (ne `load`) |
| `AcqRel` | `swap`, `compareExchange`, `fetch...` |
| `SeqCst` (výchozí) | všech |

V nativním programu se pořadí napsané u atomické funkce stane tím pořadím LLVM; počítané pořadí (parametr `order` uvnitř metod `Atomic`) vybere za běhu jednu z pěti instrukcí, což optimalizátor zredukuje na jednu, když je pořadí u volání známé. Čtení s `Release`/`AcqRel` a zápis s `Acquire`/`AcqRel` se provedou jako `SeqCst` (Rust panikaří). **[OTEVŘENÉ]** Chyba překladu pro takovou napsanou kombinaci, jako `invalid_atomic_ordering` v Rustu. Pro neúspěšný `compareExchange` se použije čtecí část zadaného pořadí (`AcqRel` → `Acquire`, `Release` → `Relaxed`), jako v C++. Interpret běží v jednom vlákně, takže tam pořadí nic nemění. 

**`Mutex<T>`** – hodnota, kterou v jednu chvíli používá jen jedna část programu: pro hodnoty, které nejsou `Copy` (`List`, `String`, struktury), a pro změny o více krocích, které musí proběhnout spolu. Je to čistě knihovna, klíčové slovo `lock` neexistuje:

```
void fn log(i32 x) {
    mut g := own LOG.lock().unwrap();     // zamkne; g je strážce
    g.push(x);                            // automatická dereference na List uvnitř
    if (g.len() > 10) { return; }
}                                         // g končí: odemčeno (i při return, break, try, panic)
```

| Metoda | Význam |
|---|---|
| `Mutex::new(own v)` | nový, odemčený (`const fn`) |
| `lock()` → `Result<MutexGuard<T>, PoisonError<MutexGuard<T>>>` | počká, až bude odemčený, a zamkne ho |
| `tryLock()` → `Result<MutexGuard<T>, TryLockError<MutexGuard<T>>>` | nečeká: `WouldBlock`, když je zamčený, `Poisoned(e)` |
| `isLocked()`, `isPoisoned()` | jaký je právě teď |
| `clearPoison()` | hodnota je zase v pořádku |
| `intoInner()` → `Result<T, PoisonError<T>>` | samotná hodnota; `Mutex` se spotřebuje |

- Přes strážce `.pole` / `.metoda()` dosáhnou na hodnotu (§16.7), `*g` je celá hodnota (`*COUNT.lock().unwrap() += 1;`); změny potřebují proměnnou strážce s `mut`. Zámek se otevře, když strážce skončí (jeho `Drop`).
- Strážce si půjčuje svůj `Mutex`: dokud žije, `Mutex` nejde změnit ani předat dál a funkce nemůže vrátit strážce svého lokálního `Mutex`. Strážce ani `Mutex` nejde zkopírovat a strážce zůstává ve svém vlákně (není `Send`).
- **Otrávení** (poisoning, jako v Rustu): když vlákno zpanikaří a drží přitom strážce, může být hodnota změněná jen napůl. Od té chvíle vrací `lock()` `Err`, takže `.unwrap()` zpanikaří i v ostatních vláknech, místo aby použila rozbitou hodnotu. `e.intoInner()` strážce přesto vydá.
- Vlákno, které zamyká `Mutex`, jenž už samo drží, by čekalo navždy; místo toho zpanikaří (Rust nechává otevřené, co z toho se stane). V interpretu to platí pro každé čekání, které nemá kdo ukončit: když všechna vlákna programu čekají bez časového limitu, jedno z nich zpanikaří (nativní program by zůstal viset).

**`Condvar`** – čekání, až jiné vlákno něco změní v `Mutex` (jako v Rustu). `wait` zámek odemkne, usne, a když ho někdo vzbudí, zase zamkne:

```
static Mutex<bool> READY = own Mutex::new(false);
static Condvar CHANGED = own Condvar::new();

// jedno vlákno                              // druhé vlákno
*READY.lock().unwrap() = true;               mut g := own READY.lock().unwrap();
CHANGED.notifyOne();                         while (!*g) { g = own CHANGED.wait(own g).unwrap(); }
```

| Metoda | Význam |
|---|---|
| `wait(own g)` | spí, dokud ho někdo nevzbudí; může se vzbudit i samo, proto se podmínka ověřuje v cyklu |
| `waitWhile(own g, f)` | ten cyklus: čeká, dokud je `f(mut hodnota)` `true` |
| `waitTimeout(own g, time)` | nejvýš `time`; vrátí `(strážce, bool)`, `true`: čas vypršel |
| `notifyOne()`, `notifyAll()` | vzbudí jedno / všechna čekající vlákna |

Je složený z `Atomic<u32>` a funkcí `sync::waitWhile(a, value)`, `sync::waitWhileFor(a, value, time)`, `sync::wakeOne(a)`, `sync::wakeAll(a)`, které vlákno uspí, dokud má `Atomic<u32>` danou hodnotu. Program si z nich může udělat vlastní zámky, stejně jako je udělaný `Mutex`.

**`Arc<T>`** – jedna hodnota na haldě s několika vlastníky, i v několika vláknech (jako v Rustu). `a.copy()` dá dalšího vlastníka, ne další hodnotu; hodnota skončí s posledním z nich. Vlastníci ji jen čtou (automatická dereference, `*a`), takže co mají měnit, patří dovnitř do `Mutex` nebo `Atomic`: `Arc<Mutex<T>>`.

| Metoda | Význam |
|---|---|
| `Arc::new(own v)`, `a.copy()` | první vlastník, další vlastník |
| `strongCount()`, `ptrEq(b)` | kolik je vlastníků, jestli oba vlastní tutéž hodnotu |
| `getMut()` → `Option<&mut T>`, `tryUnwrap()` → `Result<T, Arc<T>>` | hodnota ke změně / samotná hodnota, když je toto jediný vlastník |

`Arc` potřebuje haldu, takže s `--no-heap` v `std::sync` chybí. (`pub use` něčeho ze `std::heap` se při vypnuté haldě vynechá, v každém modulu.) `Weak` z Rustu zatím není.

**`OnceLock<T>`** – hodnota nastavená jednou za běhu a potom jen čtená (konfigurace načtená při startu, tabulka spočítaná při prvním použití):

| Metoda | Význam |
|---|---|
| `OnceLock::new()` | prázdný (`const fn`) |
| `getOrInit(init)` | hodnota; první volání ji nastaví na výsledek `init` (funkce `own T fn()`), takže `init` proběhne jen jednou |
| `set(own v)` → `Result<void, T>` | nastaví ji; když už nastavená byla, `v` se vrátí v `Err` |
| `get()` | hodnota (výpůjčka); když ještě nastavená nebyla, program skončí |
| `isSet()` | jestli už byla nastavena |

Ostatní vlákna, která mezitím zavolají `getOrInit`, na hodnotu počkají. Když `init` zpanikaří, hodnota zůstane nenastavená a další volání to zkusí znovu.

**`LazyLock<T>`** – hodnota, kterou při prvním použití vytvoří funkce zadaná na začátku (jako Rustí `LazyLock`). Používá se přímo přes automatickou dereferenci (§16.7): `.pole`, `.metoda()`, `[ ]` a `*x` dosáhnou na hodnotu a první z nich zavolá funkci.

```
own Config fn loadConfig() { ... }
static LazyLock<Config> CONFIG = own LazyLock::new(loadConfig);

println("{0}", CONFIG.level);            // tady proběhne loadConfig(), jen jednou
c := *CONFIG;                   // výpůjčka hodnoty
x := TABLE[3];                  // `[ ]` dosáhne i na pole uvnitř
```

| Metoda | Význam |
|---|---|
| `LazyLock::new(init)` | `init` je funkce `own T fn()` (pojmenovaná funkce; lambda zatím nemůže být hodnotou globální proměnné); `const fn` |
| `force()` | hodnota; první volání ji vytvoří (to dělají i `*x` a `.pole`) |
| `isInit()` | jestli už je hodnota vytvořená |

- Když funkce, která hodnotu vytváří, použije stejný `LazyLock` (přímo nebo přes jiné funkce), zpanikaří (jinak by čekala navždy). Ostatní vlákna čekají, až bude hodnota hotová. Když funkce zpanikaří, zůstane `LazyLock` nepoužitelný: zpanikaří i každé další použití (jako v Rustu).
- `OnceLock` je pro hodnotu nastavenou zvenku (`set`, nebo na každém místě jiné `init` přes `getOrInit`); `LazyLock` má vždy svou vlastní funkci.

**Obyčejný Flint.** Všechny tyto typy jsou napsané ve Flintu (`std/sync.fl`) bez jakýchkoli práv, která program nemá: mají `impl InnerMut` (§16.7), svá data mění uvnitř `unsafe` přes ukazatel a `Atomic<T>` volá atomické funkce z `std::core` (`atomicLoad`, `atomicStore`, `atomicSwap`, `atomicCompareExchange`, `atomicAdd`, `atomicSub`, `atomicAnd`, `atomicOr`, `atomicXor`, `atomicIsLockFree`; každá bere ukazatel a kromě poslední `Ordering`). Tyto funkce jsou jediné, co dodává kompilátor (deklarované `extern` bez `"C"`, což smí jen standardní knihovna); volat je smí kdokoli uvnitř `unsafe`. `Ordering` je definované v `std::core` (takže ho vidí každý soubor) a `std::sync` ho předává dál.

**Pravidla.** `const` těchto typů (nebo struktury, která je obsahuje) je chyba: každé použití `const` je nová kopie, takže by se změna ztratila; použij `static`. Nejde je kopírovat přes `.copy()`. Obě pravidla plynou z `InnerMut`, ne ze jmen typů. `static`, který je obsahuje, se nikdy neuklízí (jako v Rustu), ani paměť na haldě v něm (bez varování o úniku).

### 17.9 Vlákna: `std::thread`

```
use std::sync::{Arc, Mutex};
use std::thread;

void fn main() {
    total := own Arc::new(own Mutex::new(0));
    mine := own total.copy();
    h := own thread::spawn(move i32 fn() => {      // běží v novém vlákně systému
        *mine.lock().unwrap() += 5;
        return 42;
    });
    println("{0}", h.join().unwrap());             // počká, až skončí: 42
    println("{0}", *total.lock().unwrap());        // 5
}
```

| | |
|---|---|
| `thread::spawn(own f)` → `JoinHandle<T>` | spustí closure nebo funkci `own T fn()` v novém vlákně; když ho systém spustit nemůže, zpanikaří |
| `h.join()` → `Result<T, PanicError>` | počká na konec vlákna (`own this`): `Ok` s výsledkem `f`, `Err`, když zpanikařilo |
| `h.isFinished()` | jestli už skončilo |
| `thread::yieldNow()`, `thread::panicking()` | pustí ke slovu ostatní vlákna / jestli toto vlákno uklízí po panice |

- `spawn` je `own JoinHandle<T> fn spawn<T, F>(own F f) where F : own T FnOnce(), Send, 'static where T : Send, 'static`. Vlákno může běžet déle než funkce, která ho spustila, takže si closure nesmí půjčovat lokální proměnné: `move` jí je předá (§8.4), a co používá víc vláken, patří do `Arc` nebo `static`. Co není `Send`, se do vlákna nedostane.
- **Panika ukončí jen své vlákno** (jako v Rustu): vypíše se zpráva, vlákno uklidí, co vlastní, a `join()` vrátí `Err(e)` s `e.message()`. Ostatní vlákna běží dál.
- `JoinHandle` zahozený bez `join()` nechá vlákno běžet samo; když skončí `main`, skončí program i jeho ostatní vlákna.
- Obyčejný Flint (`std/thread.fl`) nad funkcemi runtime `flint_thread_*` (§17.5) se startovní funkcí `extern "C"` (§18.2); nic v něm není vyhrazené pro standardní knihovnu.
- **V interpretu** (`flint run --interp`) fungují vlákna stejně a se stejným výsledkem. Jsou to také vlákna systému, ale střídají se: běží vždy jen jedno a dalšímu dá slovo po několika příkazech a vždy, když samo čeká (`sleep`, `join`, zámek, soubor, síť). Výpočet se tam tedy vlákny nezrychlí. Vlákna s rozsahem (`thread::scope` z Rustu) přijdou později.

**Kanály: `std::sync::mpsc`** (jako v Rustu: mnoho odesílatelů, jeden příjemce). Odeslaná hodnota patří příjemci:

```
use std::sync::mpsc;

tx, rx := own mpsc::channel<String>();
tx2 := own tx.copy();                              // další odesílatel téhož kanálu
a := own thread::spawn(move void fn() => { tx.send(own String::from("a")).unwrap(); });
b := own thread::spawn(move void fn() => { tx2.send(own String::from("b")).unwrap(); });
foreach (msg in rx) { println("{0}", msg); }       // skončí, až zmizí všichni odesílatelé
```

| Metoda | Význam |
|---|---|
| `tx.send(own v)` → `Result<void, SendError<T>>` | nikdy nečeká; když už příjemce není, `Err(e)`, a `e.intoInner()` hodnotu vrátí |
| `rx.recv()` → `Result<T, RecvError>` | počká na další hodnotu; `Err`, když žádná není a všichni odesílatelé zmizeli |
| `rx.tryRecv()` → `Result<T, TryRecvError>` | nečeká: `Empty` nebo `Disconnected` |
| `rx.recvTimeout(time)` → `Result<T, RecvTimeoutError>` | čeká nejvýš `time`: `Timeout` nebo `Disconnected` |

Příjemce nejde kopírovat a používat ho smí vždy jen jedno vlákno (je `Send`, ne `Sync`). I kanály jsou obyčejný Flint (`std/sync/mpsc.fl`): `Arc` s `Mutex` a `Condvar`.

### 17.10 Kontrola souborů v editoru

`flint check` souboru uvnitř projektu (nad ním je složka s `main.fl`) zkontroluje celý program, takže modul se kontroluje se jmény, která používá. Soubor s `pub` věcmi a bez `main` jde zkontrolovat i samostatně. Pro editory čte `flint check --json --path soubor.fl -` text souboru ze stdin; chyba v jiném souboru se ukáže u `use`, které k němu vede.

### 17.11 Soubory a složky: `std::fs`, `std::io`, `std::path`

Jako stejnojmenné moduly Rustu, napsané ve Flintu nad běhovými funkcemi `flint_fs_*` (§17.5; POSIX na Linuxu/macOS, funkce `…W` s cestami v UTF-16 na Windows; v interpretu Rustí `std::fs`). Potřebují haldu a operační systém (`--no-heap` hlásí chybu u `use std::fs`).

```
use std::fs;
use std::fs::File;
use std::io::{Read, Write, Seek, SeekFrom};

void fn main() {
    fs::createDirAll("out/logs").unwrap();
    fs::write("out/a.txt", "první řádek\n").unwrap();            // string, String, u8[], List<u8>
    text := own fs::readToString("out/a.txt").unwrap();

    mut f := own File::options().append(true).open("out/a.txt").unwrap();
    f.writeAll("druhý řádek\n".bytes()).unwrap();

    foreach (item in fs::readDir("out").unwrap()) {
        entry := own item.unwrap();
        println("{0} {1}", entry.fileName(), entry.fileType().isDir());
    }
    match (fs::readToString("chybi.txt")) {
        Ok(t) => { println("{0}", t); }
        Err(e) => { println("{0} ({1})", e, e.kind()); }   // No such file or directory (os error 2) (NotFound)
    }
}
```

**`std::io`**: `Error` (přesouvaný typ jako v Rustu, takže funkce vracejí `own Result<T, Error>`: `kind()` → `ErrorKind`, `rawOsError()` → `Option<i32>`, `message()` → `Option<string>`; vzniká přes `Error::from(kind)`, `Error::new(kind, text)`, `Error::other(text)` (text = `string` nebo `String`, cokoli s `AsRef<string>`) nebo `Error::fromRawOsError(n)`; tiskne se jako vlastní text, nebo text systému a `(os error n)`. Rozdíl od Rustu: `Error::new` bere jen text, ne libovolnou chybu (Rustí `Box<dyn Error>`; Flint zatím nemá `dyn`)), `ErrorKind` (`NotFound`, `PermissionDenied`, `AlreadyExists`, `NotADirectory`, `IsADirectory`, `DirectoryNotEmpty`, `ReadOnlyFilesystem`, `StorageFull`, `InvalidInput`, `InvalidData`, `UnexpectedEof`, `WriteZero`, `Interrupted`, `Unsupported`, `Other`; pro síť `ConnectionRefused`, `ConnectionReset`, `HostUnreachable`, `NetworkUnreachable`, `ConnectionAborted`, `NotConnected`, `AddrInUse`, `AddrNotAvailable`, `NetworkDown`, `BrokenPipe`, `WouldBlock`, `TimedOut`) a traity, které může implementovat kdokoli:

| Trait | Musí napsat | Dostane |
|---|---|---|
| `Read` | `own Result<usize, Error> fn read(mut this, mut u8[] buf)` (0 = konec) | `readExact(mut buf)`, `readToEnd(mut List<u8>)`, `readToString(mut String)` (`InvalidData` při špatném UTF-8) |
| `Write` | `this.format(u8[] buf)` → `own Result<usize, Error>`, `flush(mut this)` | `writeAll(buf)` |
| `Seek` | `seek(mut this, SeekFrom pos)` → `own Result<u64, Error>` (`SeekFrom::Start(u64)`, `End(i64)`, `Current(i64)`) | `rewind()`, `streamPosition()` |
| `BufRead` (chce i `Read`) | `fillBuf(mut this)` → `own Result<&u8[], Error>` (přečtené bajty, prázdné = konec), `consume(mut this, usize n)` | `readUntil(u8 konec, mut List<u8>)`, `readLine(mut String)` → počet bajtů (0 = konec, konec řádku zůstává), `lines()` (`own this`): iterátor `Result<String, Error>` bez `\n` a `\r\n` |

**`BufReader<R>`** a **`BufWriter<W>`** (jako v Rustu, vyrovnávací paměť 8 KB nebo `withCapacity(n, …)`) šetří volání systému u čehokoli s `Read` / `Write`:

```
foreach (line in BufReader::new(File::open("a.txt").unwrap()).lines()) { println("{0}", line.unwrap()); }

mut out := own BufWriter::new(own File::create("b.txt").unwrap());
out.writeAll("řádek\n".bytes()).unwrap();
out.flush().unwrap();          // jinak se zbytek zapíše na konci života `out`, ale chyba není vidět
```

Oba mají `getRef()`, `getMut()` a `buffer()`, `BufReader` i `intoInner()`. `BufWriter::intoInner()` nejdřív zapíše zbytek a dá `Result<W, IntoInnerError<BufWriter<W>>>`: když se to nepovede, `e.error()` řekne proč a `e.intoInner()` vrátí zapisovač zpátky.

**`std::fs`**:

| | |
|---|---|
| `File::open(p)`, `File::create(p)`, `File::createNew(p)` | otevře pro čtení / vytvoří nebo vyprázdní pro zápis / vytvoří, `AlreadyExists`, když existuje; `own Result<File, Error>` |
| `File::options()` = `OpenOptions::new()` | `.read(b)`, `.write(b)`, `.append(b)`, `.truncate(b)`, `.create(b)`, `.createNew(b)`, `.open(p)`; volby, které k sobě nesedí (nic ke čtení ani zápisu, `truncate` bez `write`, `create` bez zápisu), dají `InvalidInput`, jako v Rustu |
| `File` | `Read`, `Write`, `Seek`, `metadata()`, `setLen(n)`, `syncAll()`, `syncData()`; sám se zavře (`Drop`) |
| `read(p)` → `List<u8>`, `readToString(p)` → `String`, `write(p, data)` | celé soubory |
| `copy(from, to)` → `u64`, `rename(from, to)`, `removeFile(p)` | |
| `createDir(p)`, `createDirAll(p)`, `removeDir(p)`, `removeDirAll(p)` | `removeDirAll` smaže odkaz, ne to, kam vede |
| `readDir(p)` → `ReadDir` | `Iterator` hodnot `Result<DirEntry, Error>` bez `.` a `..`; `DirEntry`: `path()`, `fileName()`, `fileType()`, `metadata()` |
| `metadata(p)`, `symlinkMetadata(p)` → `Metadata` | `isFile()`, `isDir()`, `isSymlink()`, `len()`, `modified()` → `SystemTime`, `permissions().readonly()`, `fileType()` |
| `exists(p)` → `Result<bool, Error>` | `Ok(false)`, když tam nic není |

Každý parametr s cestou je generický, `P path where P : AsRef<Path>`, takže sedí `string`, `String`, `Path` i `PathBuf`; `write` bere `C data where C : AsRef<u8[]>` (i pevné pole `u8[4]`). Funkce se smí jmenovat `copy`, i když je `copy` klíčové slovo (`fs::copy`, v každém modulu).

**`std::path`**: `Path` (kopírovací struktura, která si půjčuje text, jako `&Path`) a `PathBuf` (text vlastní; půjčuje se jako `Path` přes `Deref`). `Path::new(text)`, `asStr()`, `parent()`, `fileName()`, `fileStem()`, `extension()` (vše `Option`), `join(p)`, `withFileName(n)`, `withExtension(e)`, `isAbsolute()`, `isRelative()`, `hasRoot()`, `exists()`, `isFile()`, `isDir()`; `PathBuf::new()`, `PathBuf::from(text)`, `push(p)` (absolutní `p` nahradí celou cestu), `pop()`, `setFileName(n)`, `setExtension(e)`, `asPath()`. Části odděluje `/`, na Windows i `\` (`C:` začíná disk); `mainSeparator()`. Cesty jsou text v UTF-8 (jméno ve složce, které není UTF-8, dá `InvalidData`).

**`std::env`** (jako v Rustu; potřebuje haldu a operační systém):

| | |
|---|---|
| `args()` | iterátor `String` s argumenty programu, první je program sám: `foreach (a in env::args().skip(1))`. Argument, který není platný text, program zastaví. |
| `var(name)` → `own Result<String, VarError>` | proměnná prostředí; `VarError::NotPresent`, nebo `NotUnicode` |
| `vars()` | iterátor dvojic `(String, String)`, stav v okamžiku volání |
| `unsafe setVar(name, value)`, `unsafe removeVar(name)` | změní prostředí programu; `unsafe`, protože mimo Windows nesmí prostředí zároveň číst jiné vlákno. Špatné jméno (prázdné, s `=`) program zastaví. |

**`std::env::consts`**: `OS`, konstanta se jménem systému, pro který se program překládá, stejnými slovy jako v Rustu: `"windows"`, `"linux"`, `"macos"`, `"android"`, `"freebsd"` …: `const bool ON_WINDOWS = consts::OS == "windows";`. Je složená z `cfg(...)` (§5.5).

Argumenty se píšou za `--`: `flint run main.fl -- --host 7777`. `main` zůstává bez parametrů.

### 17.12 Čas: `Duration`, `SystemTime`

`std::time` má jako Rust: `Duration` (kopírovací; `Duration::new(secs, nanos)`, `fromSecs`, `fromMillis`, `fromMicros`, `fromNanos`, `fromSecsF64`; `asSecs()`, `asMillis()`, `asMicros()`, `asNanos()`, `asSecsF64()`, `subsecMillis()` …, `isZero()`, `checkedAdd`, `checkedSub`, `saturatingSub`; `+`, `-`, `==`, `<`; tiskne se jako `1.5s`) a `SystemTime` (kalendářní hodiny: `SystemTime::now()`, `durationSince(earlier)` → `Result<Duration, SystemTimeError>`, `elapsed()`, `checkedAdd`, `checkedSub`, `+`/`-` `Duration`, porovnání; `UNIX_EPOCH`). `Metadata::modified()` vrací `SystemTime`.

---


### 17.13 Hashování: `std::hash`

Jako Rustí `std::hash`: `trait Hash { void fn hash<H>(this, mut H state) where H : Hasher; }` – typ předá svá data `Hasher`u; `trait Hasher` má `finish()` → `u64`, `write(u8[])` a výchozí metody `writeU8` ... `writeU64`, `writeUsize`, `writeI8` ... `writeIsize`, `writeLengthPrefix(n)`, `writeStr(s)`. `DefaultHasher` je SipHash-1-3 jako v Rustu: `DefaultHasher::new()` (klíče 0, 0) dává stejná čísla jako Rustí `DefaultHasher::new()`, `DefaultHasher::withKeys(k0, k1)`.

`Hash` mají všechna celá čísla, `bool`, `char`, `string`, `String` (stejně jako jeho text) a pole, řezy, n-tice (do 8), `Option`, `Box` a `List` hashovatelných hodnot. Vlastní typ ho dostane přes `#[derive(Hash)]` (spolu s odvozeným `==`) nebo ručně: předá každé pole, které porovnává `==`.

```
impl Hash for Point {
    void fn hash<H>(this, mut H state) where H : Hasher {
        this.x.hash(mut state);
        this.y.hash(mut state);
    }
}
```

### 17.14 JSON: `std::json`

Jako `serde_json::Value` v Rustu (tam je to samostatná knihovna, ne std). Obyčejný kód ve Flintu v `std/json.fl`; překladač o něm nic neví.

```
use std::json;
use std::json::Value;

mut v := own json::parse("{\"name\": \"Bob\", \"age\": 42, \"tags\": [\"a\"]}").unwrap();
println("{0}", v["name"].asStr().or("?"));      // Bob
println("{0}", v["age"].asI64().or(0) + 1);     // 43
println("{0}", v["missing"].isNull());          // true
v["tags"].push(own Value::text("b"));
v["city"] = own Value::text("Brno");
println("{0}", v);                              // kompaktní JSON
println("{0}", v.toStringPretty());             // odsazení dvěma mezerami
```

- `enum Value { Null, Bool(bool), Number(Number), String(String), Array(List<Value>), Object(Map) }`, `type Map = HashMap<String, Value>`, `copy enum Number { PosInt(u64), NegInt(i64), Float(f64) }` (celé číslo zůstane přesné, jako v serde_json).
- `json::parse(text)` → `own Result<Value, json::Error>`; chyba má `message()`, `line()`, `column()` (od 1, sloupec počítá bajty) a vypíše se jako `expected value at line 1 column 5`. Jako serde_json: přísný JSON (bez čárky na konci, bez komentářů), `\uXXXX` i s náhradními páry, nejvýš 128 úrovní vnoření, číslo příliš velké pro `u64`/`i64` se stane floatem.
- Čtení: `v["klíč"]` a `v[i]` dají hodnotu, nebo `null`, když chybí (i u hodnoty jiného druhu); `get(klíč)` / `at(i)` dají `Option`. `isNull()`, `isBool()`, `isNumber()`, `isString()`, `isArray()`, `isObject()`, `isI64()`, `isU64()`, `isF64()`; `asBool()`, `asI64()`, `asU64()`, `asF64()`, `asNumber()`, `asStr()`, `asArray()`, `asObject()` dají `Option` (u textu, polí a objektů výpůjčky).
- Stavění: `Value::Null`, `Value::Bool(true)`, `Value::text("x")`, `Value::int(-5)`, `Value::uint(7)`, `Value::float(2.5)` (NaN a nekonečno dají `null`), `Value::array()`, `Value::object()`, nebo `Value::Array(own list)` / `Value::Object(own map)`.
- Změny: `push(own v)` (pole), `insert(klíč, own v)` → stará hodnota, `remove(klíč)`, `getMut(klíč)`, `atMut(i)`, `asArrayMut()`, `asObjectMut()`; `v["klíč"] = own x` dá hodnotu pod klíč (chybějící klíč dostane nejdřív `null`, z `null` se stane objekt), `v[i] = own x` nahradí prvek (index mimo rozsah zastaví program), jako `IndexMut` v serde_json.
- Výpis: `println("{0}", v)`, `v.toString()` a `v.toJson()` dají kompaktní JSON, `v.toStringPretty()` odsazený. Objekt vypíše klíče v pořadí vložení (jako serde_json s `preserve_order`; `remove` přesune poslední klíč na uvolněné místo). Float se vypíše jako v serde_json: číslice s `.0`, když nemá desetinnou část (`2.0`, `1000000000000000.0`, `0.00001`), s exponentem, když je hodně velký nebo malý (`1.8446744073709552e19`, `1e-6`).
- `take()` hodnotu vydá a na jejím místě nechá `null`.
- `==` porovná hodnoty (objekty bez ohledu na pořadí klíčů); `Value::default()` je `null`.
- Vlastní typy: `json::toString(v)`, `json::toStringPretty(v)`, `json::fromString<T>(text)` pro každý typ se `Serialize` / `Deserialize` (`#[derive(Serialize, Deserialize)]`, §17.16); `json::toValue(v)` a `json::fromValue<T>(own value)` jdou přes `Value`, která má oba traity také.

### 17.15 Síť: `std::net`

Jako `std::net` Rustu, napsané ve Flintu (`std/net.fl`) nad běhovými funkcemi `flint_net_*` (§17.5; BSD sockety na Linuxu/macOS, Winsock na Windows, kde se programy linkují s `ws2_32`; v interpretu Rustí `std::net`). Potřebuje haldu a operační systém. Chyby jsou `io::Error` (§17.11), socket se zavře sám, když skončí jeho vlastník (`Drop`).

```
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

// klient
mut s := own TcpStream::connect("example.com:80").unwrap();
s.writeAll("GET / HTTP/1.0\r\nHost: example.com\r\n\r\n".bytes()).unwrap();
mut answer := own String::new();
s.readToString(mut answer).unwrap();

// server
l := own TcpListener::bind("127.0.0.1:8080").unwrap();
foreach (item in l.incoming()) {
    mut client := own item.unwrap();
    client.writeAll("hello\n".bytes()).unwrap();
}                                             // tady se spojení zavře
```

| Typ | |
|---|---|
| `TcpStream` | `connect(addr)`, `connectTimeout(socketAddr, duration)`; `Read` a `Write` (nepotřebují `mut`, jako `impl Read for &TcpStream` v Rustu), `peek(mut buf)`, `shutdown(Shutdown::Read / Write / Both)`, `peerAddr()`, `localAddr()`, `tryClone()`, `setReadTimeout(Option<Duration>)`, `setWriteTimeout`, `readTimeout()`, `writeTimeout()`, `setNodelay(b)`, `nodelay()`, `setTtl(n)`, `ttl()`, `setNonblocking(b)`, `takeError()` |
| `TcpListener` | `bind(addr)` (port 0 = volný vybere systém), `accept()` → `Result<(TcpStream, SocketAddr), Error>`, `incoming()` (nekonečný `Iterator` hodnot `Result<TcpStream, Error>`), `localAddr()`, `tryClone()`, `setTtl`, `ttl`, `setNonblocking`, `takeError` |
| `UdpSocket` | `bind(addr)`, `sendTo(buf, addr)`, `recvFrom(mut buf)` → `Result<(usize, SocketAddr), Error>`, `peekFrom`, `connect(addr)` a potom `send`, `recv`, `peek`; `localAddr`, `peerAddr`, `tryClone`, časové limity, `setBroadcast`, `setTtl`, `joinMulticastV4(group, interface)` / `V6`, `leaveMulticastV4` / `V6`, `setMulticastLoopV4` / `V6`, `setMulticastTtlV4`, `setNonblocking`, `takeError` |
| `Ipv4Addr`, `Ipv6Addr`, `IpAddr` (`V4` / `V6`) | `Ipv4Addr::new(192, 168, 1, 10)`, `parse(text)`, `localhost()`, `unspecified()`, `broadcast()`, `octets()`, `segments()`, `toBits()`, `fromBits(n)`, `isLoopback()`, `isPrivate()`, `isMulticast()` …, `toIpv6Mapped()`, `toIpv4Mapped()` |
| `SocketAddrV4`, `SocketAddrV6`, `SocketAddr` (`V4` / `V6`) | `SocketAddr::new(ip, port)`, `parse("[::1]:80")`, `ip()`, `port()`, `setIp`, `setPort`, `isIpv4()`, `isIpv6()`; IPv6 také `flowinfo()`, `scopeId()` |

- Adresy jsou kopírovací typy s `==`, `<`, `Hash` a `Printable`; čtou se a vypisují přesně jako v Rustu.
- `connect`, `bind` a `sendTo` berou cokoli s `trait ToSocketAddrs { own Result<SocketAddrs, Error> fn toSocketAddrs(this); }`: `string` nebo `String` `"host:port"` (jméno vyhledá systém), n-tici `(host, port)`, třeba `("example.com", 80)`, kde host je `string`, `String`, `IpAddr`, `Ipv4Addr` nebo `Ipv6Addr`, `SocketAddr`, `SocketAddrV4`, `SocketAddrV6`, řez `SocketAddr[]`. Má-li jméno víc adres, použije se první funkční. Trait mohou implementovat i vlastní typy (`SocketAddrs::of(own list)`).
- Po vypršení času dá `read` druh chyby `WouldBlock` (na Windows `TimedOut`), jako v Rustu.
- **Rozdíly proti Rustu**, většinou proto, že jazyk danou věc zatím nemá: `Ipv4Addr::parse(text)` místo `text.parse()` (není `FromStr`, stejně jako `i32::parse`), `Ipv4Addr::localhost()` místo konstanty `Ipv4Addr::LOCALHOST` (knihovna vznikla dřív, než typy mohly mít konstanty, §9.3) a `toSocketAddrs` dává vždy typ `SocketAddrs` (v Rustu libovolný iterátor, `type Iter`).

### 17.16 Hodnoty do formátů a zpět: `std::serde`

Jako crate `serde` v Rustu: typ říká, z čeho se skládá (`Serialize`), nebo si o to řekne při čtení (`Deserialize`), formát má `Serializer` a `Deserializer`. Jeden o druhém nevědí, takže každý typ funguje s každým formátem. Všechno je obyčejný kód ve Flintu.

```
use std::json;
use std::xml;
use std::heap::{List, String};
use std::serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize)]
struct Player {
    #[serde(rename = "@id")] u32 id;
    String name;
    Option<i32> age;
    #[serde(default)] List<String> item;
    #[serde(skip)] i32 cached;
}

p := own xml::fromString<Player>("<Player id='7'><name>Jan</name><item>map</item></Player>").unwrap();
println("{0}", own json::toString(p).unwrap());    // {"@id":7,"name":"Jan","age":null,"item":["map"]}
```

Atributy, všechny v `#[serde(...)]` (neznámý je chyba):

| Atribut | Kde | Význam |
|---|---|---|
| `rename = "x"` | pole, varianta, struct, enum | jméno ve formátu |
| `default` | pole | chybějící je `T::default()` |
| `default = "f"` | pole | chybějící je `f()` (cesta z tohoto souboru) |
| `skip` | pole, varianta | nezapisuje se ani nečte; pole dostane výchozí hodnotu |

- Chybějící pole `Option` je `None`; jiné chybějící pole je chyba (*"missing field `hp`"*). Pole, která struct nemá, se přeskočí, jako v serde.
- Enumy jsou "externally tagged" jako v serde: v JSON `"Empty"`, `{"Circle": 2.5}`, `{"Line": [1, 2]}`, `{"Rect": {"w": 2.0, "h": 3.0}}`.
- Traity mají čísla, `bool`, `char`, `String`, `string`, `Option`, `List`, `HashMap`, `HashSet`, `Box`, pole, tuply a `()`. Pole typu `string` si půjčuje z čteného textu, takže hodnota nemůže text přežít; když jsou v textu escape sekvence, je čtení do `string` chyba (použijte `String`), jako v serde. Stejně fungují typy s pojmenovanými lifetimy (`struct Pair<'a, 'b>`): všechny si půjčují z textu.
- Traity pro čtení mají lifetime textu, jako v serde: `Deserialize<'de>`, `Deserializer<'de>`, `Visitor<'de>`, … (§16.6). `impl`, který z textu nic nedrží, ho vynechá: `impl Deserialize for Color`.
- Ručně: `impl Serialize for T` zavolá jednu metodu `Serializer` (`serializer.serializeStr(...)`, `serializeStruct(...)` a pak `serializeField`, `end`). `impl Deserialize for T` dá `Visitor` objektu `Deserializer`, který zavolá metodu `visit...` podle toho, co našel. Traity, jejich metody i datový model jsou ty ze serde (v camelCase), v `std::serde::ser` a `std::serde::de`.
- Každý formát má vlastní typ chyby s `ser::Error` a `de::Error` (`S::Error::custom("...")`).
- `where T : Deserialize, 'static` je rustovské `DeserializeOwned`: hodnota, která si z textu nic nepůjčuje.
- Rozdíly proti serde: chybí `rename_all`, `flatten`, `tag`, `untagged` a `with`.

### 17.17 XML: `std::xml`

Druhý formát nad `std::serde`, jako rustovské `quick-xml`; obyčejný kód ve Flintu v `std/xml.fl`.

```
#[derive(Serialize, Deserialize)]
struct Link { #[serde(rename = "@href")] String href; #[serde(rename = "$text")] String text; }

l := own Link { href = own String::from("flint.dev"), text = own String::from("Flint") };
println("{0}", own xml::toString(l).unwrap());     // <Link href="flint.dev">Flint</Link>
```

- `xml::toString(v)`, `xml::toStringPretty(v)` (elementy na vlastních řádcích), `xml::toStringWithRoot("jmeno", v)`, `xml::fromString<T>(text)`; všechny vracejí `Result` s `xml::Error` (`line()`, `column()`, vypíše se jako `missing field \`name\` at line 2 column 4`).
- Vrchní element se jmenuje jako struct (nebo jeho `rename`, nebo varianta enumu). Číslo, text ani mapa vlastní jméno nemají a potřebují `toStringWithRoot`. Při čtení na jménu vrchního elementu nezáleží (u enumu je to varianta).
- Pole je element, `<name>Jan</name>`. Jméno začínající `@` je atribut, `$text` je text samotného elementu.
- Seznam je opakovaný element, `<item>a</item><item>b</item>`; prázdný po sobě nic nenechá, takže k opětovnému přečtení potřebuje `#[serde(default)]`. Seznam přímo v seznamu je chyba. `None` se vynechá.
- Enum v poli: `<shape><Circle>2.5</Circle></shape>`, bez dat `<shape>Empty</shape>` (čte se i `<shape><Empty/></shape>`). Mapa má klíče jako jména elementů.
- Čtení zná komentáře, CDATA, `<?xml ...?>`, `&lt;` `&gt;` `&amp;` `&quot;` `&apos;` a `&#...;`; `<!DOCTYPE>` se přeskočí a jeho entity nejsou známé. Elementy smí být 128 úrovní hluboko. Čísla a `bool` smí mít kolem sebe mezery, text se nechává, jak je. Jmenné prostory se nevykládají: `a:b` je jméno jako každé jiné.

## 18. Implementace

- Kompilátor je napsaný v Rustu a používá knihovny `logos` (lexer), `chumsky` (parser), `ariadne` (chybové hlášky) a `clap` (příkazová řádka).
- Fáze: lexer → načtení modulů (přečte soubory z `use`, dá jménům jejich modul) → parser → checker (jména, typy, měnitelnost, přesuny, výpůjčky) → interpret.
- Testy: `cargo test` spustí příklady, pravidla výpůjček (`tests/borrowing.rs`), tvary `main` (`tests/main_fn.rs`), n-tice, `Result` a převody (`tests/tuples_results.rs`), cykly (`tests/loops.rs`), `copy struct` a obyčejné struktury (`tests/copy_struct.rs`), přetypování (`tests/casts.rs`), pole, slicy a `foreach` (`tests/arrays.rs`), enumy (`tests/enums.rs`), `match` s hodnotou a více vzorů v jedné větvi (`tests/match_expr.rs`), globální proměnné, `const`, `const fn` a proměnné nastavené později (`tests/globals.rs`), délky polí spočítané při překladu (`tests/const_lens.rs`), výpočty v číselných argumentech (`tests/const_args.rs`), ukazatele a `unsafe` (`tests/pointers.rs`), generika a traity (`tests/generics.rs`), metody stejného jména z více traitů (`tests/same_names.rs`), `#[derive]` a generátory (`tests/derive.rs`, `tests/derive_core.rs`), `if const` (`tests/if_const.rs`), `std::serde` a JSON (`tests/serde.rs`), `std::xml` (`tests/xml.rs`), `::` u věcí typů a jména typů (`tests/type_dot.rs`), `Option`, generické enumy, metody a traity u enumů a výchozí metody traitů (`tests/options.rs`), moduly, `use`, `pub` a `std` (`tests/modules.rs`), varování na nepoužité `use` (`tests/unused_use.rs`), `List`, `Set`, `String<N>` z `std::heapless` a prvky jazyka pod nimi (`tests/heapless.rs`), halda a `Drop` (`tests/heap.rs`), `string` a `String`, `Printable` s `Writer`, formátování v `print` (`tests/strings.rs`), nativní překladač a jeho cache (`tests/native.rs`), `std::term`/`time`/`random` (`tests/runtime.rs`), automatická dereference (`tests/deref.rs`), `std::sync` (`tests/sync.rs`), samostatné bloky a `drop` (`tests/blocks.rs`), úklid a co si půjčuje (`tests/drop_check.rs`), dvoufázové výpůjčky (`tests/two_phase.rs`), indexery (`tests/index.rs`), `std::json` a `match (mut x)` (`tests/std_json.rs`).
- `flint run` přeloží program do nativního spustitelného souboru (jako `cargo run`, viz 18.1) a spustí ho; `flint run --interp` ho spustí v **interpretu procházejícím strom**. Když chybí clang nebo linker, překlad selže, nebo program používá něco, co nativní překladač ještě neumí, `flint run` vypíše poznámku na stderr a spustí program v interpretu. Přepínače haldy `--heap-stats`/`--heap-limit` vždy používají interpret.

```
flint run soubor.fl      zkontroluje, přeloží a spustí (návratový kód: 0, hodnota z `i32 fn main()`, nebo 1 při chybě)
flint run --interp soubor.fl   zkontroluje a spustí v interpretu
flint run --release soubor.fl  optimalizovaný nativní překlad
flint run soubor.fl -- a b     argumenty pro program (`std::env::args`, §17.11)
flint check soubor.fl    jen zkontroluje (návratový kód 0 nebo 1; varování ho nemění)
flint build soubor.fl    přeloží do nativního programu (viz 18.1); -o VÝSTUP ho pojmenuje
flint run / flint build        bez souboru: hlavní soubor z flint.toml (18.4)
--no-heap                (run, check) `std::heap` nejde použít
--heap-stats             (run, interpret) alokace a uvolnění na haldě na konci
--heap-limit BAJTY       (run, interpret) simuluje malou haldu
```

### 18.1 Nativní překladač (`flint build`)

- `flint build main.fl` zapíše LLVM IR jako text (jeden `.ll` na modul) do složky `build/` vedle souboru, zavolá nainstalovaný `clang`, který každý modul přeloží na objektový soubor (`clang -c`), a slinkuje je do `main` (na Windows `main.exe`). Do Flintu se nelinkuje žádná knihovna LLVM. Proměnná `FLINT_CLANG` může určit program clang. Na Windows clang potřebuje linker: Visual Studio Build Tools (MSVC) nebo MinGW.
- **Inkrementálně:** `build/cache.txt` drží pro každý modul hash zdrojáku, hash rozhraní (signatury jeho funkcí) a hashe rozhraní modulů, které `use`-uje. Modul se překládá znovu jen když se změnil jeho zdroják nebo soubor v jeho `includeStr` / `includeBytes`, chybí jeho `.o`, nebo modul, který používá, změnil rozhraní. Celý program se pořád pokaždé kontroluje; nakonec se slinkují všechny `.o`.
- **Zatím podporováno (kroky 1–9):** `void fn main()` / `i32 fn main()` (návratový kód), funkce s parametry čísel/`bool` (`T x` se kopíruje, `mut T x` = proměnná volajícího, volání `f(mut x)`) vracející číslo, `bool` nebo `void`, rekurze, volání i mezi moduly (`modul::fn()`); (krok 4) struktury a `copy struct` s metodami (`impl`, `this`/`mut this`/`own this`, `Typ::fn()`), struktury jako parametry a výsledky (`own T fn` nová hodnota, `T fn` výpůjčka), n-tice (`t.0`, `a, b := t;`), pevná pole i 2D, `[v; n]`, indexování s kontrolou mezí, `$`, `.len`, slicy `a[1..3]`/`a[0..<2]` a parametry `i32[]`/`mut i32[]`, proměnné typu slice (`i32[] p = list;`), `foreach (x in a)`/`foreach (mut x in a)`, `.copy()`, výpůjčky `v := mut p` a jejich přesměrování; (krok 5) enumy s daty i bez dat (`: u8`, výchozí varianta, metody v `impl`), `match` (i `_`, krátké a pojmenované vzory), `(Status)n` a `(u8)s`, `==` a `print` enumů bez dat, `Option<T>` (`Some`/`None`), `Result<T, E>` (`Ok`/`Err`), `try`, `.or()`, `.unwrap()`, `.expect()`, `.isSome()`/`.isNone()`/`.isOk()`/`.isErr()` (typ `None`/`Ok`/`Err` se bere z místa, kam hodnota jde); (krok 6) generické funkce, struktury a `impl`, i s číselnými parametry (`Stack<T, usize N>`, `sum<usize N>(i32[N] v)`), typové argumenty napsané nebo odvozené z hodnot, traity s `impl Trait for`, výchozí metody, `Comparable`/`Equatable` u struktur (`<`, `==`); (krok 7) ukazatele v `unsafe`: `&x`, `&mut x`, `&a[i]`, `*p`, zápis `*p = v`, `(*p).x`, `(*p)++`, `p + n`, `p - n`, `p++`, `==`/`!=`, pevné adresy `(*const u32)0x4000`, ukazatele v parametrech, výsledcích a polích struktur (`*mut u8 buf`, `mut *mut u8 slot` s `f(mut p)`), pole ukazatelů; (krok 8) `string` (textové literály, parametry, výsledky, `==`, `<`, `+`), `String` (`String::from`, `append`, `len()`, `String` půjčený tam, kde se čte `string`), `Box<T>`, `List<T>` (`push`, `pop`, `insert`, `remove`, `clear`, `list[i]`, `list.len()`, výřezy, `foreach`, `List<T>::of`), `impl Drop`, `x.copy()` s novou pamětí na haldě, `toString()`, `string::format`, `print`/`panic` s formátovacím textem, `Printable` s `Writer`, `T::parse(text)`, `Status::from(n)`, výpis a `==` polí, n-tic, enumů s daty, `Option` a `Result`; (krok 9) `const`, `static`, `static mut` (v `unsafe`), `const fn`, typové aliasy, globální hodnoty nastavené před spuštěním `main` (v pořadí modulů), lambdy a funkce jako hodnoty (`f := i32 fn(i32 x) => x * 3;`, funkční parametry), `std::heapless` (`List<T, N>`, `String<N>`, `Set<E>`, `tryPush` …), `E::count()`, `E::fromIndex(i)`, `e.index()`, uniony, `Iterable`/`Sliceable` ve `foreach` a výřezech. Zatím ne: `? :` s hodnotami, které vlastní paměť na haldě. Paměť haldy se bere přes `malloc`; každá vlastněná hodnota se uklidí tam, kde ji uklidí interpret (konec bloku, `return`, `break`, přiřazení nové hodnoty; předaná hodnota se neuklidí dvakrát), ve stejném pořadí, takže `impl Drop` vypíše totéž. `std::heap` se překládá jako samostatný modul (`build/std.heap.o`). Generický kód se přeloží pro každou kombinaci typů v každém modulu, který ho používá (`linkonce_odr`, linker nechá jednu kopii); všechny celočíselné typy, `f32`, `f64`, `bool`, `char`; lokální proměnné (`x := …`, `i32 x = …`, nastavené později, lokální `const`), `=` a `+=` atd., `++`/`--`, všechny operátory včetně `? :` a zkráceného `&&`/`||`, přetypování; `if`/`else`, `while`, `do … while`, `for`, `foreach (i in a..b)`, `break`, `continue`, `return`; `print` textového literálu, čísla nebo `bool` (stejný výstup jako `flint run`). Přetečení a dělení nulou zastaví program hláškou `runtime error: … (at soubor:řádek:sloupec)` a kódem 1, jako interpret. Malý runtime v C (`build/flint_rt.c`) se přeloží jednou. Cokoli jiného je v `flint build` chyba „… is not yet supported by the native compiler“ (`flint run` pak použije interpret).
- clang se hledá v `FLINT_CLANG`, pak v PATH, pak (Windows) v `C:\Program Files\LLVM\bin`.
- **Nepoužitý kód se vynechá:** každá funkce a hodnota se překládá do vlastní sekce (`-ffunction-sections -fdata-sections`) a linker vyhodí ty, které nic nepoužívá (`--gc-sections` na Linuxu a pro čipy, `-dead_strip` na macOS, `/OPT:REF` na Windows s MSVC), jako Rust a C. Standardní knihovna tak stojí jen to, co program volá (program s `println("x")` nemá žádnou z textových metod `std::core`). Zůstanou i nepoužité: funkce a statické proměnné s `#[unsafe(export)]` (může je volat C nebo čip) a vše s `#[unsafe(section(...))]` (`@llvm.used`, jako Rustové `#[used]`). Vstupní bod určuje linker (`ENTRY(...)` ve skriptu linkeru). Startovací kód a vektory přerušení napsané přes `asm(".section ...")` zůstanou, když jejich sekci drží skript linkeru (`KEEP(*(.vectors))`, jako v C), a s nimi i to, kam skáčou. Textové literály sdílejí jednu sekci a zůstávají.
- **Přepínače:** `--release` překládá s `-O3` do `build/release/` a malé funkce se tam vkládají i mezi moduly (výchozí je ladicí překlad `-O0 -g` v `build/`); `--target=<triple>` (např. `--target=aarch64-linux-gnu`) překládá pro jinou platformu do `build/<triple>/` (clang potřebuje C knihovnu a linker té platformy). `-o soubor` pojmenuje program.
- **`flint run`** používá stejnou složku a cache; spustitelný soubor jde do složky překladu (`build/main`, `build/release/main`). Každý soubor programu jiný než `main.fl` má vlastní složku `build/<jméno>/` (i u `flint build`), takže programy jedné složky (jako `examples/`) se navzájem nepřepisují.

### 18.2 Knihovny v C (`extern "C"`)

Nativní programy mohou volat funkce knihoven v C (a v každém jazyce, který funkce pro C exportuje, např. Rust s `#[no_mangle] pub extern "C" fn` přeložený jako `staticlib`). Interpret C volat neumí (`flint run --interp` skončí běhovou chybou).

```
extern "C" f64 fn sqrt(f64 x);          // funkce v C: bez těla, končí `;`
extern "C" void fn grow(*mut Pt p, i32 by);
extern "C" *const u8 fn getenv(*const u8 name);

extern "C" struct Pt {                   // pole rozložená jako struktura v C
    i32 x;
    i32 y;
}

void fn main() {
    mut p := own Pt { x = 2, y = 3 };
    mut name := own String::from("HOME");
    unsafe {                             // kód v C se nekontroluje: volání jen v `unsafe`
        println("{0}", sqrt(2.0));
        grow(&mut p, 10);
        home := own String::fromC(getenv(name.cText()));
    }
}
```

- Víc deklarací může být pohromadě v bloku: `extern "C" { i32 fn getTime(); pub i32 fn adc_read(i32 pin); }`. `#[proof(trusted)]` před deklarací dovolí volat ji z dokázaných funkcí (§8.5).
- Parametry a výsledky: celočíselné typy do 64 bitů, `f32`, `f64`, `bool`, ukazatele (na tyto typy, na `void` nebo na struktury `extern "C"`); výsledek i `void`. Argumenty se předávají hodnotou: žádné parametry `mut`/`own`, struktury a pole se předávají ukazatelem (`*const Pt p`, `*mut Pt p`, `&p`, `&mut p`). Jméno v C je jméno deklarace (i v modulu: `extern "C"` v `game/audio.fl` volá funkci `play`, ne `game::audio::play`).
- Funkci v C nejde použít jako hodnotu (obal ji funkcí ve Flintu).
- **Funkce Flintu, které volá C** (zpětná volání, jako `extern "C" fn` s tělem v Rustu): `extern "C" i32 fn byValue(*const void a, *const void b) { ... }` je obyčejná funkce Flintu (kontroluje se jako každá jiná, funguje i v interpretu), která používá volací konvenci C, takže ji C může volat. Parametry a výsledek mají stejná pravidla jako výše. Jako hodnota má **typ funkce C** `extern "C" i32 fn(*const void, *const void)`, což je typ, který C zná (parametr funkce v C, pole struktury `extern "C"`); `extern "C"` před typem funkce patří k jeho vnějšímu `fn`, stejně jako v deklaraci. Typ funkce Flintu a typ funkce C jsou různé typy: lambdu ani obyčejnou funkci Flintu nejde předat do C. Volání hodnoty typu funkce C z Flintu nepotřebuje `unsafe` (jako v Rustu). Jméno se do C neexportuje (C dostane funkci jen jako hodnotu), pokud není exportovaná:
- **Atributy** `#[unsafe(...)]` před funkcí nebo `static` na nejvyšší úrovni říkají linkeru něco, co kompilátor nedokáže ověřit, proto se (jako v Rustu 2024) píšou vždy s `unsafe`. Každý atribut je `jmeno` nebo `jmeno("hodnota")`; jeden v každém `#[...]`, víc jich může jít za sebou. Bez `unsafe`, neznámý, dvakrát nebo před čímkoli jiným = chyba.
  - `#[unsafe(export)]` (v Rustu `#[unsafe(no_mangle)]`): C vidí položku pod prostým jménem bez cesty modulu: `#[unsafe(export)] extern "C" void fn app_main() { ... }` (např. vstupní bod, který volá zavaděč nebo SDK, nebo funkce knihovny psané ve Flintu), `#[unsafe(export)] static Desc app_desc = ...;`. Funkce musí být `extern "C"` s tělem. Všechna exportovaná jména sdílí jeden jmenný prostor C: stejné jméno exportované dvakrát je chyba a `main` exportovat nejde (nativní program dává C vlastní `main`). Kód ve Flintu používá exportovanou položku normálně; `pub` dál rozhoduje, jestli ji vidí jiné moduly Flintu.
  - `#[unsafe(section(".iram1"))]` (v Rustu `#[unsafe(link_section = "...")]`): kód funkce nebo paměť static jde do této sekce linkeru (potřeba na mikrokontrolérech: kód v RAM, popis aplikace, který hledá zavaděč). Ne na `const` (nemá paměť), funkci C bez těla ani generickou funkci. Static v sekci musí mít hodnotu, kterou nativní kompilátor umí uložit jako data.
- **Statiky jako data**: hodnota `static`/`const` složená z čísel, `bool`, ukazatelů z adres, struktur, unionů, n-tic a polí (`[0; N]`) se ukládá přímo do obrazu programu; ostatní hodnoty nastaví kód, který běží před `main`.
- **Assembler** (v Rustu `asm!` a `global_asm!`, ve Flintu bez `!`):
  - Ve funkci, jen v `unsafe`: `asm("add {0}, {1}, {2}", out(reg) r, in(reg) a, in(reg) b);`. Víc řetězců = řádky spojené novým řádkem. `{0}`, `{1}` (nebo `{}` = další v pořadí) zastupují operandy, `{{` / `}}` jsou závorky; každý operand bez pojmenovaného registru musí být v textu. Operandy: `in(reg) hodnota`, `out(reg) místo` (místo dostane potom hodnotu registru; může to být proměnná zatím bez hodnoty, `i32 r;`), `lateout(reg) místo` (smí použít registr vstupu), `inout(reg) místo`, `const N` (celé číslo vepsané do textu). Pojmenovaný registr místo `reg`: `in("a2") x` (pak se do textu nepíše). V registru může být číslo, ukazatel a hodnota funkce C. Kód smí číst a zapisovat paměť (jako Rust bez `options(...)`, které Flint zatím nemá).
  - Mimo funkce: `asm(".section .text.start", ".globl _start", "_start:", "  j main");` jde do objektového souboru tak, jak je (startovací kód, vektory přerušení); `{` a `}` se musí zdvojit.
  - Text je v syntaxi assembleru daného cíle (na x86 zatím AT&T, Rust používá Intel). Spouští ho jen nativní programy; interpret ohlásí chybu.

```
extern "C" void fn qsort(*mut void base, u64 n, u64 size, extern "C" i32 fn(*const void, *const void) cmp);

extern "C" i32 fn byValue(*const void a, *const void b) {
    unsafe {
        x := *(*const i32)a;
        y := *(*const i32)b;
        return x < y ? -1 : (x > y ? 1 : 0);
    }
}

void fn main() {
    mut i32[5] v = [5, 3, 9, 1, 7];
    unsafe { qsort((*mut void)&mut v, 5, 4, byValue); }
    println("{0}", v);                            // [1, 3, 5, 7, 9]
}
```
- `...` na konci parametrů: mohou následovat další argumenty jako u `printf` v C: `extern "C" i32 fn printf(*const u8 fmt, ...);`, `printf(f.cText(), n, 2.5, s.cText())`. Další argumenty jsou čísla, `bool` nebo ukazatele, rozšířené jako v C (malá celá čísla a `bool` na `int`, `f32` na `double`); text se předává přes `cText()`.
- Ukazatele, které nikam neukazují, jako `std::ptr` v Rustu: `use std::ptr;` a pak `ptr::null<T>()` (`*const T`) a `ptr::nullMut<T>()` (`*mut T`); typ jde vynechat tam, kde je známý (`*mut u8 p = ptr::nullMut();`, argument). `p.isNull()` řekne, jestli ukazatel takový je (i v interpretu).
- `ptr::read(p)` dá hodnotu na `p`, aniž by ji odtud vzal (bitová kopie, `ptr::read` v Rustu), `ptr::write(p, own v)` tam dá hodnotu, aniž by uklidil tu starou (`ptr::write` v Rustu). Jen uvnitř `unsafe`: pak smí být použita nebo uklizena právě jedna z obou kopií. `ptr::copy(from, to, count)` přenese víc hodnot najednou, `ptr::dropInPlace(p, count)` je uklidí na místě (§15.10). Stejně jako atomické funkce je dodává překladač; všechno ostatní je napsané nad nimi.
- `std::mem` (`use std::mem;`), obyčejný Flint nad `ptr::read`/`ptr::write` jako v Rustu: `mem::swap(mut a, mut b)` prohodí dvě hodnoty, `mem::replace(mut místo, own v)` tam dá `v` a vrátí starou hodnotu, `mem::take(mut místo)` vrátí hodnotu a nechá tam `T::default()` (`T : Default`). `mem::forget(own x)` se hodnoty vzdá bez úklidu. `ManuallyDrop<T>` a `MaybeUninit<T>`: §15.7.
- **`mem::sizeOf<T>()`** (v Rustu `mem::size_of::<T>()`): kolik bajtů zabere hodnota typu `T`, jako `usize`, i s nevyužitými bajty kvůli zarovnání, takže je to zároveň vzdálenost dvou sousedů v poli. Bez `unsafe`, pro každý typ (`mem::sizeOf<Player>()`, `mem::sizeOf<(u8, i64)>()`), i pro typový parametr v generickém kódu. Je to `const fn`: `const usize HEADER = mem::sizeOf<Header>();`; může být i délkou pole (`u8[mem::sizeOf<Header>()]`, §5.2), ale ne s typovým parametrem `T` generického kódu, který není známý ani v bloku `const { }`.
  - Velikost platí pro cíl překladu, i v `const` (`*const u8` má na ESP32 4 bajty a na PC 8; `flint run` bere tento počítač). `usize` má všude 8 bajtů (§4), takže `string` a `&u8[]` mají 16 bajtů i na 32bitovém čipu.
  - Na co hodnota jen ukazuje, se nepočítá: `List<u8>` je stejně velký prázdný i plný.
  - Pole struktury leží v pořadí, v jakém jsou napsaná, a enum má místo pro data všech svých variant za sebou, takže velikosti mohou být větší než v Rustu, který si pole řadí sám a varianty nechá sdílet místo (`Option<Box<T>>` má na PC 16 bajtů, v Rustu 8).
- **Volatile přístup** (registry čipu), jako `p.read_volatile()` / `p.write_volatile(v)` v Rustu: `unsafe { GPIO_OUT.writeVolatile(1 << 8); u32 v = GPIO_IN.readVolatile(); }`. Každé volání je právě jedno čtení nebo zápis, které optimalizace nikdy nevynechá, nezopakuje ani nesloučí. Pro čísla, `bool` a ukazatele; `writeVolatile` potřebuje ukazatel `*mut`. Jen uvnitř `unsafe`.
- `extern "C" struct` a `extern "C" union` (i s `copy`): pole jen čísla, `bool`, ukazatele, pevná pole a jiné struktury a uniony `extern "C"`, v pořadí a zarovnání jako v C.
- Text: `s.cText()` u `String` dá `*const u8` na jeho bajty, za kterými je bajt 0 (platí, dokud se `String` nezmění nebo nezanikne); `String::fromC(p)` (jen v `unsafe`) zkopíruje text z C ukončený bajtem 0 do nového `String`.
- Linkování (`flint build` i `flint run`): `--link SOUBOR` přidá knihovnu (`.a`, `.lib`), objektový soubor (`.o`, `.obj`) nebo zdroják v C (`.c`, přeloží ho clang); `-l JMÉNO` přilinkuje knihovnu podle jména (`-l m` = libm na Linuxu, `-l foo` = `libfoo.a` / `foo.lib`), `-L SLOŽKA` přidá složku, kde `-l` hledá. Knihovna v Rustu: `crate-type = ["staticlib"]`, `--link target/release/libjmeno.a` (Windows `jmeno.lib`; standardní knihovna Rustu může potřebovat systémové knihovny, např. `-l ws2_32 -l userenv -l ntdll` na Windows).
- Příklad: `examples/native_c/` (`flint run examples/native_c/main.fl --link examples/native_c/geo.c -l m`).
- Plánováno: struktury hodnotou, typy funkcí C v hlavičkách `use c`, jména knihoven ve zdrojáku nebo v souboru projektu, generátor deklarací z `.h` souborů.

### 18.3 Import hlaviček v C (`use c`)

`use c "soubor.h";` přečte hlavičku v C nainstalovaným clangem a udělá z ní modul se vším, co z ní Flint umí použít. Knihovna v C tak nepotřebuje ručně psané deklarace:

```
use std::ptr;
use c "sqlite3.h" as sql;                // `as` dá modulu jméno (jinak jméno souboru, `sqlite3`)
use c "math.h";

void fn main() {
    mut *mut sql::sqlite3 db = ptr::nullMut();
    mut name := own String::from(":memory:");
    unsafe {
        println("{0}", math::sqrt(2.0));
        if (sql::sqlite3_open(name.cText(), &mut db) == sql::SQLITE_OK) { ... }
    }
}
```

- Co se importuje: funkce (jako `pub extern "C"`, volají se v `unsafe`), struktury a uniony (`extern "C" struct`, `extern "C" union` s poli; typ, jehož pole v hlavičce nejsou nebo je nejde použít, např. bitová pole, je struktura bez polí a používají se jen ukazatele na ni). Struktura nebo union bez jména deklarované uvnitř jiné se jmenují podle svého pole: `struct Event { union { int key; } data; }` dá `Event_data`; člen beze jména je pole `anon1`, `anon2`… (`Event_anon1`). Typy, které leží v unionu, dostanou `impl NoDrop`. Dále se importují hodnoty enumů a konstanty `#define` s čísly, jednoduchými výrazy (`(1 << 3)`) a texty (`const`) a jména `typedef` čísel a struktur (`pub type uLong = u64;`).
- Typy: `char` → `u8` (text je `*const u8`, viz `cText()`/`String::fromC`), `int` → `i32`, `long` → `i64` (na Windows `i32`), `size_t` → `u64`, `const T*` → `*const T`, `T*` → `*mut T`, `T**` → `*mut *mut T`, enumy → `i32`, ukazatele na funkce → `*mut void` (bez funkce předej `ptr::nullMut()`).
- Funkce s proměnným počtem argumentů (`printf`) se importují s `...`. Běhová knihovna C ve Windows (UCRT) má `printf` a příbuzné funkce v `stdio.h` jen jako `inline`; pro jejich použití si o skutečné funkce řekněte jako crate `libc` v Rustu: `defines = ["_NO_CRT_STDIO_INLINE"]` a `libs = ["legacy_stdio_definitions"]` v sekci `[c]` souboru `flint.toml` (18.4).
- Neimportuje se (s důvodem, který se ukáže při použití jména): funkce se strukturami nebo uniemi hodnotou nebo s `long double`, funkce `static`/`inline`, makra s parametry, globální proměnné knihovny. Jména začínající `_` se vynechají.
- Hlavička se hledá ve složce souboru, ve složce projektu, ve složkách z `-I SLOŽKA` (`flint run/build/check -I include` nebo proměnná prostředí `FLINT_CFLAGS`) a v systémových složkách clangu. Samotná knihovna se linkuje jako v 18.2 (`-l sqlite3`, `--link soubor.c`).
- Modul se zapíše do `build/c/<jméno>.fl` (dá se číst, se seznamem toho, co se neimportovalo) a vytvoří se znovu, jen když se změní hlavička nebo soubor, který vkládá.
- Vyzkoušeno se `stdio.h`, `math.h`, `string.h`, `pthread.h`, zlib a SQLite. Příklad: `examples/c_import/` (`flint run examples/c_import/main.fl --link examples/c_import/shapes.c -l m`).
- Plánováno: knihovny v Rustu přes vygenerované rozhraní pro C.

### 18.4 Soubor projektu (`flint.toml`)

`flint.toml` ve složce projektu drží to, co by se jinak psalo pokaždé jako přepínače. `flint run`, `flint build` i `flint check` (a tím i rozšíření pro VS Code) ho najdou ve složce souboru nebo nad ní. Bez jména souboru spustí `flint run` a `flint build` hlavní soubor projektu (i z podsložky).

```toml
[project]
name = "game"                 # jméno programu z `flint build` (jinak jméno hlavního souboru)
main = "main.fl"              # hlavní soubor (jinak main.fl)

[c]                           # hlavičky a knihovny v C (18.2, 18.3)
include = ["C:/sqlite"]       # složky pro `use c "soubor.h"` (jako -I)
defines = ["SQLITE_THREADSAFE=0"]   # jako -D
link = ["sqlite3.lib", "lib/util.c"] # soubory k přilinkování (jako --link)
libs = ["m"]                  # knihovny podle jména (jako -l)
libDirs = ["C:/sqlite/lib"]   # kde se `libs` hledají (jako -L)

[target]                      # pro co `flint build` překládá (18.5)
triple = "riscv32-unknown-none-elf"  # cíl pro clang (jako --target)
flags = ["-march=rv32imc", "-mabi=ilp32"]  # další volby clangu pro procesor
linkerScript = "esp32c3.ld"   # kam na čipu jde kód a data (-T)

[windows]
console = false               # `flint build`: program bez okna konzole (jinak true)
icon = "game.ico"              # `flint build`: ikona programu

[modules]                     # jména modulů, která znamenají soubory
board = "boards/esp32.fl"     # `use board;` znamená tento soubor
```

- `[modules]`: `use board;` / `use board::Led;` načte soubor uvedený u `board` (jako přejmenování závislosti v Cargo.toml), takže stejný program se pro jinou desku sestaví změnou jednoho řádku. Jméno je jménem modulu v programu (`board::Led`). Znamená jeden soubor (bez modulů uvnitř); `std` přejmenovat nejde.
- `[target] flags` dostane každé volání clangu, překlad i linkování. Program `#![noStd]` se linkuje přes `ld.lld`; příznak `-fuse-ld=...` ve `flags` místo něj vybere jiný linker (např. `-fuse-ld=bfd` pro GNU linker z toolchainu GCC).
- `[windows] console = false` je pro programy s vlastními okny (v Rustu `#![windows_subsystem = "windows"]`): Windows jim neotevře konzoli. Co takový program vypíše, pak není vidět, ani hláška při panice. Mění jen `flint build` pro Windows; `flint run` konzoli nechává, takže při vývoji je všechno vidět, a na jiných systémech nedělá nic.
- `[windows] icon = "game.ico"` je ikona souboru `.exe`, kterou ukazuje Průzkumník a hlavní panel; cesta začíná u `flint.toml`. Musí to být soubor `.ico` (může mít víc velikostí). Mění jen `flint build` pro Windows; jinde nedělá nic.
- Cesty jsou relativní ke složce s `flint.toml`. Přepínače na příkazové řádce se k hodnotám ze souboru přidají.
- Čte se jen tato část TOML: `[sekce]`, `klíč = "text"`, seznamy `["a", "b"]` (i přes více řádků), komentáře `#`. Neznámá sekce nebo klíč je chyba s číslem řádku, aby se překlep tiše neignoroval.
- Bez `flint.toml` vše funguje jako dřív (složka projektu je nejbližší složka s `main.fl`).
- Plánováno: knihovny v Rustu (`[rust]`), `flint add` pro stažení knihovny.

### 18.5 Programy bez standardní knihovny (`#![noStd]`)

Jako `#![no_std]` / `#![no_main]` v Rustu, pro mikrokontroléry bez operačního systému:

```flint
#![noStd]
#![noMain]

#[panicHandler]
void fn onPanic(PanicInfo info) {     // info.message, info.file, info.line, info.column
    while (true) { }
}

#[unsafe(export)]
extern "C" void fn app_main() { ... }  // vstupní bod, který volá startovací kód
```

- **Vnitřní atributy** `#![...]` stojí úplně na začátku souboru a patří jemu (`#[...]` patří položce za ním).
- **`#![noStd]` v libovolném modulu**: modul nepotřebuje nic kromě `std::core` a jiných modulů `#![noStd]`: jeho prelude je `std::core`, nemůže `print`, nemá heap (`std::heap`, `String`, `Box`, `List`) a smí `use` jen moduly, které samy začínají `#![noStd]` (Flint nemá crate, proto se značí po souborech; ze std jsou označené `core`, `fmt`, `mem`, `ptr` a `math`). Program se standardní knihovnou moduly `#![noStd]` používat smí.
- **`#![noStd]` v hlavním souboru**: program se sestaví bez C runtime a knihovny C (`-nostdlib`) jako soubor ELF (`main.elf`) pro čip (např. `espflash flash main.elf`). Potřebuje `#![noMain]` (nic nevolá `main`; program exportuje svůj vstupní bod) a právě jeden panic handler. Konstanty a statiky musí mít hodnoty, které jdou uložit jako data v obrazu (před vstupním bodem neběží žádný kód); číslo, `bool` nebo `char` může dát i `const fn` (`const usize N = mem::sizeOf<Header>();`), která se spustí při překladu. `flint run` ho odmítne spustit. Přilinkuje se malý samostatný runtime: hlášení paniky, `memcpy`/`memmove`/`memset`/`memcmp` (LLVM je může volat), dělení 64bitových čísel, zámek pro široké atomiky.
- **Formátovaný text** funguje bez heapu přes `std::fmt::Write` (§16.7): `serial.format("{0} ms\r\n", time)`. Funguje i `panic(text, hodnoty...)`; zpráva se skládá v pevném bufferu 256 bajtů a delší se ořízne. Desetinná čísla (`f32`, `f64`) tu zatím nejde formátovat ani parsovat, je to chyba při překladu.
- **`#![noMain]`** (jen v hlavním souboru): `main` není potřeba a nikdo ji nevolá.
- **`#[panicHandler] void fn jmeno(PanicInfo info) { ... }`** (v Rustu `#[panic_handler]`; ne `unsafe`): volá se při každé panice (přetečení, špatný index, `panic(...)`, `unwrap` ničeho). Nesmí se nikdy vrátit (žádné `return`, končí nekonečnou smyčkou). Jen v programech `#![noStd]`, právě jeden. `PanicInfo` je struktura z `std::core` s `string message`, `string file`, `u32 line`, `u32 column`; **známá výjimka**: tento typ knihovny vyplňuje kompilátor (jako lang item v Rustu), je na seznamu k revizi takových výjimek.
- **Příklad:** `examples/esp32_blink` bliká LEDkou na ESP32 (Xtensa) nebo ESP32-C3 (RISC-V) bez ESP-IDF. `hal.fl` má traity jako Rustový `embedded-hal` a `embedded-io` (`OutputPin`, `InputPin`, `Read`, `ReadReady`, `Write`, `Clock`, `DelayNs`), `boards/esp32.fl` a `boards/esp32c3.fl` je implementují přes registry a `flint.toml` vybírá desku (`[modules] board = ...`) a cíl. Bootloader ESP-IDF (přidá ho `espflash`) nemaže `.bss`, proto příznaky obsahují `-fno-zero-initialized-in-bss` a linker skripty v `.bss` nic nepovolí. `examples/esp32_reaction` je hra na postřeh nad stejnými moduly desek: tlačítko (`InputPin`), výpis do počítače (`Write`) a čas (`Clock`). `examples/esp32_guess` je hra „uhodni číslo“ hraná z klávesnice počítače: `b.serial.format(...)`, `b.serial.readReady()` (čeká nějaký bajt?), `readLine(&mut buf)` (čeká na Enter; příliš dlouhý řádek nebo text, který není UTF-8, je chyba) a `readTyped(&mut buf)` (totéž, ale navíc ukazuje psané znaky a rozumí Backspace, protože `espflash monitor` neumí ani jedno). Přerušení se nepoužívají: ESP32 si pamatuje 128 přijatých bajtů, a když jich přijde víc, než je program přečte, ztratí se.

### 18.6 Testy: `#[test]` a `flint test`

```
i32 fn damage(i32 force) { return force * 4; }

#[test]
void fn damageGrows() {
    assertEq(damage(3), 12);
}

#[test]
#[shouldPanic(expected = "out of bounds")]
void fn badIndex() { ... }

#[test]
#[ignore = "potřebuje síť"]
void fn download() { ... }

#[test]
Result<void, string> fn reads() { ... }      // Err = test neprošel
```

- `#[test]` stojí před obyčejnou funkcí bez parametrů, která vrací `void` nebo `Result<void, E>` (obecně typ s `Termination`, jako `main`). Test je ve stejném souboru jako kód, který zkouší, a vidí i jeho soukromé funkce.
- **Mimo `flint test` test v programu není** (`flint run`, `flint build`), jako v Rustu. `flint check` a editor testy kontrolují. `cfg(test)` je `true` v programu s testy: při `flint test` a v jedné ze dvou kontrol `flint check` (§5.6).
- **`flint test`** přeloží projekt a spustí testy hlavního souboru a modulů, které používá; `main` se nevolá. Pak každý soubor ze složky `tests/` vedle hlavního souboru jako samostatný program, který moduly projektu používá přes `use` a vidí jen jejich `pub` (jako `tests/` v Cargu). Návratový kód je 0, když všechny prošly.

```
flint test                    všechny testy projektu (flint.toml)
flint test physics.fl         testy jednoho souboru a modulů, které používá
flint test damage             jen testy s „damage“ ve jméně (jméno je i s modulem: physics::damageGrows)
flint test --exact physics::damageGrows
flint test --ignored          jen testy s #[ignore]; --include-ignored: všechny
flint test --list             jen vypíše jména
flint test --no-capture       výpisy testů ukazuje hned, i u těch, které prošly
flint test --test-threads 1   kolik testů běží najednou
flint test --interp           v interpretu; dál --release, --no-heap, -l, -L, --link, -I
```

- Výpis testu (`print`, `eprint`, zpráva `panic`, i z vláken, která spustil) se ukáže, jen když neprojde. Jako v Rustu **běží všechny testy v jednom programu, víc najednou ve vláknech**: `panic` ukončí jen svůj test, ale `static` proměnné, proměnné prostředí a aktuální složku mají testy společné. Pád, který není `panic` (třeba zápis na špatnou adresu v `unsafe`), ukončí celý program; `flint test` pak řekne, které testy zrovna běžely a kolik jich nezačalo. Totéž platí v interpretu (`--interp`); jeho vlákna se střídají (§17.9).
- Test běží na tomto počítači, i když je projekt pro čip: modul s `#![noStd]` jde takhle vyzkoušet bez čipu (`flint test logic.fl`), pokud nesahá na jeho registry.

### 18.7 Formátování: `flint fmt`

`flint fmt` dá zdrojovým souborům jeden pevný vzhled, jako `cargo fmt`. Mění jen mezery, odsazení, zalomení a prázdné řádky, nikdy program. Nic se nenastavuje.

```
flint fmt                     všechny soubory .fl projektu (složka s flint.toml)
flint fmt main.fl shapes      tyto soubory a všechny soubory .fl v těchto složkách
flint fmt --check             nic nemění, jen vypíše soubory, které by se změnily (návratový kód 1, když nějaké jsou)
flint fmt -                   text ze stdin na stdout (pro editory; --path říká, kde soubor leží)
```

- Složky `build`, `target`, skryté složky a složky s vlastním `flint.toml` (jiné projekty) se vynechávají. Bez `flint.toml` je potřeba soubory nebo složky jmenovat.
- **Odsazení** jsou 4 mezery za každou otevřenou závorku; příkaz, který pokračuje na dalším řádku, má o 4 víc. `{` stojí na konci řádku, samotná jen pod řádkem, který začíná `where`, `req` nebo `ens`.
- **Bloky:** blok napsaný celý na jednom řádku tak zůstane (`if (x) { return 1; }`). V každém jiném bloku má každý příkaz, deklarace a větev `match` vlastní řádek. `else` stojí hned za `}` bloku na více řádcích.
- **Uvnitř příkazu** zůstává zalomení autora; dlouhé řádky se nelámou a krátké nespojují.
- **Komentáře** zůstávají na místě. Komentáře za kódem, které stojí pod sebou v jednom sloupci, mají společný sloupec i potom. Zůstane nejvýš jeden prázdný řádek za sebou a žádný za `{` ani před `}`.
- Konce řádků (`\n` nebo `\r\n`) zůstanou jako na prvním řádku souboru.
- Soubor s chybou syntaxe se ohlásí a nechá být (návratový kód 1). Výsledek se před zápisem znovu přečte: musí mít stejné tokeny a komentáře.

### 18.8 Přejmenování: `flint rename`

`flint rename` dá jménu jiné jméno v celém projektu. Je pro editory (ve VS Code `F2`): sám žádný soubor nemění, změny vypíše jako JSON.

- Co jméno znamená, ví ze stejné kontroly jako `flint check`, takže rozliší pole, metodu a proměnnou stejného jména. Texty a komentáře zůstanou.
- Projekt je hlavní soubor s moduly a také soubory, které hlavní soubor nepoužívá (`tests/`, příklady).
- Jména, která jsou jedno, se mění spolu: metoda (konstanta, typ) traitu ve všech jeho `impl`; pole varianty a jeho jméno ve vzorech `Rect { w, h } =>`.
- Změněný program se před odpovědí znovu zkontroluje. Když je nové jméno obsazené, nebo by některé jméno znamenalo něco jiného než dřív, `flint rename` řekne kde a nezmění nic.
- Nemění se: jména ze standardní knihovny (i metody, které typ má kvůli jejím traitům), jména z C a ta, která volá C (`#[unsafe(export)]`), `main` a moduly (modul se jmenuje jako jeho soubor).
- Co vidí až běžící program, si pohlídejte sami, např. jména v JSON z `#[derive(Serialize)]`: změní se s polem.

---

## 19. Otevřené otázky

1. Shadowing (`x := x + 1;`)
2. Konvence pojmenování (`main` malým písmenem, PascalCase / snake_case)
3. `struct X(u32)` jako nový samostatný typ (newtype)
4. Přetečení celých čísel v release buildu
5. Model spouštění (bytecode, nativní kompilace)
7. Jestli označovat příjemce metody při volání (`mut list.push(1)`, `own jan.retire()`); teď se neoznačuje
9. Jestli parametry `mut` jednoduchých typů (`void fn inc(mut i32 x)`) zůstanou, nebo je nahradí ukazatele
10. Nulový ukazatel: žádný není; ukazatel, který může chybět, je `Option<*const u8>` (§11.1). Otevřené: zda má být `Option<*const T>` po kompilaci stejně malý jako obyčejný ukazatel (adresa 0 znamená `None`, jako v Rustu)

---

## 20. Naplánováno, zatím neimplementováno

- Kontrolované převody čísel, které ohlásí hodnotu, která se nevejde, např. `i32.from(x)` → `Result<i32, string>` (přetypování `(i32)x` vždy uspěje)
- Další důkazy (§8.5): přetečení, dělení nulou, `unwrap`; ručně psané podmínky cyklů; konec cyklů a rekurze; kontrakty ve standardní knihovně a v traitech
- Ukazatele: `p - q`
- Interpolace řetězců `$"Skóre: {x}"` (navrženo, nepotvrzeno)
- Další části standardní knihovny v `std/` (funkce pro text; fronta / kruhový buffer a mapa s pevnou kapacitou); `Set<E>` pro enumy s víc než 64 variantami; líné `iter()` místo dočasného seznamu
- Jeden typ pro libovolnou closure (`dyn Fn` z Rustu), např. pro seznam různých closures
- Generika: generické funkce jako hodnoty, číselné parametry enumů
- Halda: `Rc` (sdílené vlastnictví), mapa a množina na haldě, `drop(x)` a samostatné bloky `{ }` pro dřívější úklid, volání `mut` metod na prvcích (`list[0].push(1)`)
- Později možné zkratky pro `Option` (`T?`, `?.`, `??`)
- Projektový soubor (jméno, verze, závislosti); varování pro soukromé typy v `pub` signaturách
- Vlákna s rozsahem, `RwLock`, `Weak`; bezpečnost `static mut` při přerušeních
