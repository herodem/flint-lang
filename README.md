# Flint

[![Build](https://github.com/herodem/flint-lang/actions/workflows/build.yml/badge.svg)](https://github.com/herodem/flint-lang/actions/workflows/build.yml)

Flint is a statically typed programming language with **memory safety without a garbage collector**.
It follows Rust's semantics (ownership, moves, borrowing, traits, `Result`), but its code reads
like C#, Java or Python: the type comes before the name, there are no `&`, `*` or lifetimes in
everyday code, and the memory rules stay invisible until you break one; then the error says how to fix it.

It is meant for application scripting as well as for low-level work: Flint compiles to native code
through LLVM/clang and can run bare metal on microcontrollers such as the ESP32.

> **Status:** experimental, version 0.2. The language is still changing.

## A taste of Flint

```
struct Player {
    String name;
    i32 score;
}

impl Player {
    void fn addPoints(mut this, i32 points) {
        this.score += points;
    }
}

// A function that can fail returns `Result`; `try` passes the error on.
own Result<i32, string> fn parseScore(string text) {
    n := try i32::parse(text);
    if (n < 0) {
        return Err("score cannot be negative");
    }
    return Ok(n);
}

void fn main() {
    mut p := own Player { name = own String::from("Jan"), score = 0 };
    p.addPoints(10);                     // `p` is lent for changing: it must be `mut`

    match (parseScore("32")) {
        Ok(n) => { p.addPoints(n); }
        Err(e) => { println("{0}", "error: " + e); }
    }
    println("{0}", string::format("{0} has {1} points", p.name, p.score));
}
```

```
$ flint run main.fl
Jan has 42 points
```

What you can find in the language:

- ownership and borrowing checked at compile time; only `mut` (the callee changes my value)
  and `own` (I give my value away) are written, both at the definition and at the call;
  a new value of a move type also shows that it gets an owner (`p := own Player { ... }`)
- structs, enums with data, tuples, `match`, `Option` / `Result` with `try`
- generics and traits (operator traits, `Deref`, indexers `impl Index<K>`), modules with `use` / `pub`
- a standard library (`std::heap`, `std::sync` with `Atomic`, `Mutex`, `OnceLock`, `Arc`, threads and channels, files, TCP/UDP sockets, `std::math`, …)
- raw pointers and `unsafe`, calling C (`extern "C"`, `use c "file.h"`), inline `asm`
- `#![noStd]` programs for bare-metal targets

The full description is in the specification: **[SPEC.md](SPEC.md)** (English) ·
**[SPEC.cs.md](SPEC.cs.md)** (Czech).

## Download

Builds for Windows, Linux and macOS are made by GitHub Actions, only when started by hand:

1. Open **[Actions → Build](https://github.com/herodem/flint-lang/actions/workflows/build.yml)** and press **Run workflow**.
2. Choose the platform (`all`, `windows`, `linux`, `macos`), whether to run the tests, whether to package
   the VS Code extension and, if you want, a GitHub Release with a version such as `v0.2.0`.
3. When the run finishes, download `flint-windows-x64`, `flint-linux-x64`, `flint-macos-arm64` or
   `flint-vscode` from its *Artifacts* (needs a GitHub login), or from
   **[Releases](https://github.com/herodem/flint-lang/releases)** if you published one.

Each download (`.zip` for Windows, `.tar.gz` for Linux and macOS) contains the `flint` program, the `std` folder (keep it next to the program),
the examples and the specification.

## Building from source

You need [Rust](https://rustup.rs) (stable). To compile Flint programs to native code you also need
**clang** ([LLVM](https://github.com/llvm/llvm-project/releases); on Windows it is found in
`C:\Program Files\LLVM\bin` too, or set `FLINT_CLANG`). Without clang, programs still run in the interpreter.

```
git clone https://github.com/herodem/flint-lang.git
cd flint-lang
cargo build --release
cargo test --release
```

The compiler is then `target/release/flint` (`flint.exe` on Windows).

## Using `flint`

```
flint run main.fl            # check, compile to a native program (via clang) and run it
flint run --interp main.fl   # run it in the interpreter instead
flint run main.fl -- a b     # arguments for the program (std::env::args)
flint test                   # run the functions marked #[test]
flint build main.fl          # only compile; only changed modules are compiled again (cache in build/)
flint build --release        # optimized build
flint check main.fl          # only check for errors
flint fmt                    # format the source files of the project (--check: only list them)
```

Without a file name, `flint` uses `main` from `flint.toml` in the current folder or above it.
`flint --help` lists all options (C headers and libraries, target triple, `--no-heap`, …).

## Examples

The [examples](examples) folder has a small program for each part of the language, for example:

| Example | What it shows |
|---|---|
| [hello.fl](examples/hello.fl) | basics: variables, functions, loops |
| [structs.fl](examples/structs.fl) | structs, methods, `mut` / `own` |
| [results.fl](examples/results.fl) | error handling with `Result` and `try` |
| [enums.fl](examples/enums.fl), [generics.fl](examples/generics.fl) | enums with data, generics and traits |
| [modules](examples/modules) | a program made of several files |
| [serde.fl](examples/serde.fl) | `#[derive(Serialize, Deserialize)]`: your own types as JSON and XML |
| [threads.fl](examples/threads.fl), [sync.fl](examples/sync.fl) | threads, channels, `Arc`, `Mutex`, `Atomic` |
| [c_import](examples/c_import), [native_c](examples/native_c) | calling C code |
| [esp32_blink](examples/esp32_blink) | bare-metal LED blink on ESP32 / ESP32-C3, no SDK |
| [esp32_reaction](examples/esp32_reaction) | reaction time game on the same boards: button, text over USB, clock |
| [esp32_guess](examples/esp32_guess) | guess the number, played with the computer's keyboard: formatted text and reading lines over USB |

### ESP32 blink

[examples/esp32_blink](examples/esp32_blink) blinks an LED with nothing but Flint, clang and
[espflash](https://github.com/esp-rs/espflash). It uses small HAL traits like Rust's
`embedded-hal`, so the same `main.fl` works on several boards; the board is chosen in `flint.toml`
(`[modules] board = ...` and `[target]`).

```
cd examples/esp32_blink
flint build                              # -> esp32_blink.elf
espflash flash --monitor esp32_blink.elf
```

[examples/esp32_reaction](examples/esp32_reaction) is a game for the same boards: press the BOOT
button when the LED lights and the board sends your time to the computer. [examples/esp32_guess](examples/esp32_guess)
is a guess-the-number game that you play in `espflash flash --monitor` with the keyboard. Build them
the same way in their folders; they use the board modules of `esp32_blink`.

ESP32-C3 (RISC-V) works with a normal clang. The classic ESP32 (Xtensa) needs Espressif's clang
(set `FLINT_CLANG` to it).

## VS Code

[editors/vscode](editors/vscode) is a VS Code extension for `.fl` files: syntax highlighting,
errors while typing, code completion, Go to Definition, hover, Find All References, snippets and a ▶ Run button.
Download `flint-vscode` from the build (see [Download](#download)) or package it yourself:

```
cd editors/vscode
npx @vscode/vsce package --allow-missing-repository --skip-license
```

Then in VS Code: `Ctrl+Shift+P` → **Extensions: Install from VSIX…**. The extension finds the compiler
through the `flint.path` setting, `target/release` in the open folder, or `PATH`.
Details (in Czech): [editors/vscode/README.md](editors/vscode/README.md).
