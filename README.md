# XIO

**한국어** | [English](README.en.md)

**Extended Input & Output for Pwnable.** 바이너리나 원격 서버와 raw 데이터를 주고받는 터미널 도구입니다.

![스크립트 없이 5단계로 셸을 얻는 데모](assets/demo.gif)

```bash
cargo install xio-pwn
```

## 왜 만들었나

포너블 문제를 처음 살펴볼 때는 익스플로잇의 구조가 아직 뚜렷하지 않습니다. 그런데도 간단한 시도 하나마다 스크립트를 쓰고, 돌리고, 고치기를 되풀이하게 됩니다. 이 단계에 필요한 것은 대부분 두 가지입니다.

1. 키보드로 칠 수 없는 바이트를 보내기
2. 받은 데이터를 읽기 쉬운 형식으로 보기

XIO는 이 두 가지를 스크립트 없이, 바이너리와 바로 대화하면서 할 수 있게 합니다.

기능과 설계는 직접 맡았고 구현은 Claude Opus 5.6으로 Rust를 사용해 진행했습니다. 같은 도구를 C로 직접 구현하는 버전은 [XIO-c](https://github.com/bschxn/XIO-c)에서 만들고 있습니다. 자세한 기능 명세는 [SPEC.md](SPEC.md)에서 확인하실 수 있습니다.

## 설치

```bash
cargo install xio-pwn
```

설치하면 `xio` 명령이 생깁니다. 패키지 이름은 `xio-pwn`입니다.

Rust 1.88 이상과 C 링커가 필요합니다. `rustc --version`이 더 낮거나 Rust가 없으면 [rustup](https://rustup.rs)으로 설치하세요. 배포판 저장소의 Rust는 이보다 오래된 경우가 많습니다. 링커는 이렇게 설치합니다.

| 시스템 | 명령 |
|---|---|
| Ubuntu, Debian, Kali | `sudo apt install build-essential` |
| Arch | `sudo pacman -S base-devel` |
| Fedora | `sudo dnf install gcc` |
| Alpine | `sudo apk add build-base` |
| macOS | `xcode-select --install` |

지우려면:

```bash
cargo uninstall xio-pwn
```

### 어디에서 되나

| 시스템 | 상태 |
|---|---|
| Linux x86-64 (glibc, musl) | 자동 시험 통과 |
| Linux ARM64, macOS, FreeBSD, NetBSD, Android | 컴파일만 확인. 실행은 아직 시험하지 못함 |

Windows에서는 WSL 안에서 쓰시길 바랍니다.

## 간단하게 체험해 보기

받은 것을 그대로 돌려주는 `cat`으로 테스트해 볼 수 있습니다.

```text
$ xio cat
xio> run
[+] Running cat (pid 72807)
xio> sl 'A'*8 + pack 0x401136          페이로드를 식으로 만들어 보내기
AAAAAAAA6\x11@\x00\x00\x00\x00\x00
xio> raw @1                            방금 받은 출력을 hex로 보기
41 41 41 41 41 41 41 41  36 11 40 00 00 00 00 00
0a
xio> set $leak unpack @1[1][8:]        첫 줄의 8번째 바이트부터 주소로 읽어 변수에 넣기
xio> p $leak
4198710 (0x401136)
xio> hex $leak + 0x10
0x401146
```

오른쪽 설명은 입력하지 않습니다. 전체 명령은 `help`에 나옵니다.

## 자주 쓰는 흐름

대상 고르기:

```text
$ xio ./vuln                로컬 바이너리
$ xio -r HOST PORT          원격 서버
$ xio                       켠 뒤에 file ./vuln 또는 remote HOST PORT
```

`file ` 뒤에서 Tab을 누르면 파일 목록이 나오고, 한 번 더 누르면 하나씩 고를 수 있습니다. 폴더는 파란색, 실행 파일은 초록색입니다.

대상 설정 후 바로 실행하거나 연결하지 않습니다. `run`이나 `interactive` 명령으로 시작합니다.

위의 데모에서 친 명령:

```text
xio> r                                       실행
xio> set $+n 64 step 8                       보낼 때마다 8씩 오르는 카운터
xio> r && s 'A'*$+n                          ↑와 Enter로 되풀이. 72는 멀쩡하고 80에서 죽음
xio> r && set $win unpack @1[1]['at: ':+6]   방금 받은 출력의 첫 줄에서 'at: ' 뒤 6바이트를 주소로
xio> hex $win
xio> s 'A'*72 + pack $win && ia              리턴 주소를 win으로 덮고 셸로 들어가기
```

다른 함수의 주소를 받았다면 `set $win $main - 0x11c6 + 0x1189`처럼 오프셋으로 계산합니다.

페이로드를 보내고, 아직 돌고 있으면 셸로 들어가기:

```text
xio> set $payload 'A'*72 + pack 0x401136
xio> r && s $payload && ia || show vars
```

- `ia`(interactive)에서는 빨간 `$ ` 뒤에 친 것이 바로 전달됩니다. Ctrl+C를 누르면 `xio>`로 돌아오고 바이너리는 계속 돕니다.
- 보낸 뒤 바이너리가 죽거나 끝나면 `&&` 뒤는 건너뛰고 `||` 뒤를 실행합니다.

길이를 늘려 가며 오프셋 찾기:

```text
xio> set $+n 64                           보낼 때마다 1씩 오르는 카운터
xio> r && s 'A'*$+n                       ↑와 Enter로 되풀이하며 언제 죽는지 보기
xio> set $+n 64 step 8                    8씩 올리기
xio> r && s 'A'*$+n + pack 0x401196       그 함수가 실행되는 길이가 정확한 오프셋
```

보낼 때마다 `[*] $+n = 72`처럼 보낸 값을 알려 줍니다. `$-n`은 내려갑니다.

XIO를 끄지 않고 셸 명령 쓰기:

```text
xio> !checksec ./vuln
xio> !objdump -d vuln | grep win
```

`!` 뒤는 줄 끝까지 모두 셸이 처리합니다. zsh를 쓰면 `.zshrc`의 별칭과 함수도 그대로 됩니다.

`!`만 치면 셸이 열립니다. 여러 명령을 이어서 칠 때 쓰고, `exit`이나 Ctrl+D로 닫으면 `xio>`로 돌아옵니다. 바이너리는 그동안에도 계속 돕니다. 그 셸에서 `xio`를 또 치면 겹쳐 뜨지 않고 돌아가는 방법을 알려 줍니다.

gdb로 확인하기:

```text
xio> gdb
```

돌고 있는 바이너리에 gdb가 붙고, gdb를 닫으면 `xio>`로 돌아옵니다. 돌고 있지 않으면 첫 명령어에서 멈춘 채로 시작합니다(리눅스만). gdb가 설치되어 있어야 합니다.

죽은 이유 보기(리눅스만):

```text
xio> r && s 'A'*100
[-] Killed by signal 11 (SIGSEGV) (core dumped)
[*] gdb core shows where it died
xio> gdb core
```

죽은 순간의 레지스터와 스택이 gdb에 그대로 나옵니다. `r && s 'A'*100 || gdb core`처럼 이으면 죽었을 때 바로 열립니다.

제한 시간이 있는 바이너리를 끝나지 않게 하기:

```text
xio> r
[-] Killed by signal 14 (SIGALRM)
[*] set ignore alarm keeps it running past its alarm
xio> set ignore alarm
xio> r
```

입력을 준비하는 동안 `alarm` 때문에 끝나지 않습니다. 다음 `run`부터 적용되고 `unset ignore`로 끕니다. 원격 서버의 제한 시간은 막을 수 없습니다.

## 문제가 생기면 아래를 참고하세요

- **`command not found: xio`**: `~/.cargo/bin`이 PATH에 없습니다. 셸 설정 파일에 `export PATH="$HOME/.cargo/bin:$PATH"`를 넣고 터미널을 새로 여세요.
- **``linker `cc` not found``**: 위의 표에서 링커를 설치하세요.
- **`gdb core`가 코어를 못 찾음**: 코어가 남는 곳은 시스템마다 다릅니다. `cat /proc/sys/kernel/core_pattern`으로 확인할 수 있고, WSL처럼 다른 프로그램이 가져가는 곳에서는 열 수 없습니다.
- **셸을 땄는데 프롬프트가 안 보임**: 정상입니다. 입력이 터미널이 아니라서 `/bin/sh`가 자기 프롬프트를 띄우지 않습니다. 명령은 그대로 됩니다.

## 라이선스

[MIT](LICENSE), Copyright (c) 2027 bschxn
