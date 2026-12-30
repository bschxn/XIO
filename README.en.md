# XIO

[한국어](README.md) | **English**

**Extended Input & Output for Pwnable.** A terminal tool for exchanging raw data with a binary or a remote server.

![Getting a shell in 5 steps without a script](assets/demo.gif)

```bash
cargo install xio-pwn
```

## Why

When you first look at a pwnable challenge, you don't know yet what the exploit will look like. Even so, every small experiment means writing a script, running it and fixing it again. At this stage you mostly need two things:

1. Sending bytes you can't type on a keyboard
2. Seeing what comes back in a readable form

XIO does both without a script, while you talk to the binary directly.

I decided the features and the design, and Claude Opus 5.6 wrote the code in Rust. I'm also writing the same tool in C by hand, in [XIO-c](https://github.com/bschxn/XIO-c). The full specification is in [SPEC.md](SPEC.md) (Korean).

## Install

```bash
cargo install xio-pwn
```

This gives you the `xio` command. The package is called `xio-pwn`.

You need Rust 1.88 or newer and a C linker. If `rustc --version` shows something older, or you don't have Rust, install it with [rustup](https://rustup.rs). The Rust in distribution repositories is often older than this. To get a linker:

| System | Command |
|---|---|
| Ubuntu, Debian, Kali | `sudo apt install build-essential` |
| Arch | `sudo pacman -S base-devel` |
| Fedora | `sudo dnf install gcc` |
| Alpine | `sudo apk add build-base` |
| macOS | `xcode-select --install` |

To remove it:

```bash
cargo uninstall xio-pwn
```

### Where it works

| System | Status |
|---|---|
| Linux x86-64 (glibc, musl) | Passes the automated tests |
| Linux ARM64, macOS, FreeBSD, NetBSD, Android | Compiles, but has not been run yet |

On Windows, please use it inside WSL.

## A quick try

`cat` sends back whatever it receives, so you can test with it.

```text
$ xio cat
xio> run
[+] Running cat (pid 72807)
xio> sl 'A'*8 + pack 0x401136          build a payload from an expression and send it
AAAAAAAA6\x11@\x00\x00\x00\x00\x00
xio> raw @1                            show the latest output as hex
41 41 41 41 41 41 41 41  36 11 40 00 00 00 00 00
0a
xio> set $leak unpack @1[1][8:]        read line 1 from byte 8 as an address
xio> p $leak
4198710 (0x401136)
xio> hex $leak + 0x10
0x401146
```

Don't type the notes on the right. `help` lists every command.

## Common tasks

Choosing a target:

```text
$ xio ./vuln                a local binary
$ xio -r HOST PORT          a remote server
$ xio                       then file ./vuln or remote HOST PORT
```

Press Tab after `file ` to list and complete file names, and press it again to pick one. Folders are blue and executables are green.

Choosing a target doesn't run it or connect to it. Start it with `run` or `interactive`.

The commands in the demo above:

```text
xio> r                                       run it
xio> set $+n 64 step 8                       a counter that goes up by 8 with every send
xio> r && s 'A'*$+n                          repeat with Up and Enter: 72 is fine, 80 crashes
xio> r && set $win unpack @1[1]['at: ':+6]   the 6 bytes after 'at: ' in line 1 of the latest output, as an address
xio> hex $win
xio> s 'A'*72 + pack $win && ia              overwrite the return address with win and enter the shell
```

If you got the address of another function, compute it from the offsets, like `set $win $main - 0x11c6 + 0x1189`.

Sending a payload and entering the shell if the binary is still running:

```text
xio> set $payload 'A'*72 + pack 0x401136
xio> r && s $payload && ia || show vars
```

- In `ia` (interactive), whatever you type after the red `$ ` goes straight to the binary. Ctrl+C returns to `xio>` and the binary keeps running.
- If the binary crashes or exits after a send, XIO skips what follows `&&` and runs what follows `||`.

Finding an offset by growing the length:

```text
xio> set $+n 64                           a counter that goes up by 1 with every send
xio> r && s 'A'*$+n                       repeat with Up and Enter until it crashes
xio> set $+n 64 step 8                    go up by 8
xio> r && s 'A'*$+n + pack 0x401196       the length that runs that function is the exact offset
```

Each send reports the value it used, like `[*] $+n = 72`. `$-n` counts down.

Using shell commands without leaving XIO:

```text
xio> !checksec ./vuln
xio> !objdump -d vuln | grep win
```

Everything after `!` goes to your shell, to the end of the line. With zsh, the aliases and functions in your `.zshrc` work too.

A bare `!` opens a shell for several commands in a row. Close it with `exit` or Ctrl+D to return to `xio>`. The binary keeps running in the meantime. Typing `xio` in that shell doesn't open a second one; it tells you how to go back.

Checking with gdb:

```text
xio> gdb
```

gdb attaches to the running binary, and closing it returns you to `xio>`. If nothing is running, the binary starts paused at its first instruction (Linux only). gdb must be installed.

Finding out why it crashed (Linux only):

```text
xio> r && s 'A'*100
[-] Killed by signal 11 (SIGSEGV) (core dumped)
[*] gdb core shows where it died
xio> gdb core
```

gdb shows the registers and the stack as they were at the crash. Chain it as `r && s 'A'*100 || gdb core` to open gdb as soon as the binary dies.

Keep a binary with a time limit running:

```text
xio> r
[-] Killed by signal 14 (SIGALRM)
[*] set ignore alarm keeps it running past its alarm
xio> set ignore alarm
xio> r
```

Its `alarm` no longer ends it while you prepare your input. This applies from the next `run`, and `unset ignore` turns it off. It cannot stop a time limit on a remote server.

## If something goes wrong

- **`command not found: xio`**: `~/.cargo/bin` is not in your PATH. Add `export PATH="$HOME/.cargo/bin:$PATH"` to your shell's configuration file and open a new terminal.
- **``linker `cc` not found``**: install a linker from the table above.
- **`gdb core` finds no core file**: where core files go depends on the system. Check it with `cat /proc/sys/kernel/core_pattern`. If another program takes them, as on WSL, xio cannot open them.
- **You got a shell but see no prompt**: this is expected. The input is not a terminal, so `/bin/sh` doesn't print its own prompt. Commands still work.

## License

[MIT](LICENSE), Copyright (c) 2027 bschxn
