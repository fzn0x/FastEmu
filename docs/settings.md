# Settings

FastEmu has settings for the whole app and settings for each game. Open the
app's settings with the gear button on the toolbar (`Ctrl+,`, `Cmd+,` on
macOS), and a game's settings with the sliders button next to it in the
library.

## App settings

The **General** tab:

| Setting | What it does | Default |
| --- | --- | --- |
| Theme | Dark or Light | Dark |
| Layout | Grid sizes all games alike; Focus enlarges one | Grid |
| Screen size | Fit fills each tile; Sharp scales by whole steps only | Fit |
| On-screen keypad | Soft keys, D-pad and number keys beside each game | On |
| Default phone | The phone profile games start with unless their own settings pick another | Generic 240x320 |

The **Keys** tab binds keyboard keys to phone keys; see
[Playing](/docs/playing/) for the defaults. **Reset to defaults** puts them
back.

## Game settings

Each game in the library keeps its own:

| Setting | What it does | Default |
| --- | --- | --- |
| Volume | From silent to full in tenths | Full |
| Allow network access | Whether the game may open connections | On |
| Text encoding | The game's `microedition.encoding` | ISO-8859-1 |
| Phone | A phone profile, or the phone the game declares, or the app's default phone | The declared phone, else the app's default |
| Touch screen | Gives the phone a touch screen, whatever its profile | On |

A game added before FastEmu 0.2.0 keeps the settings it had, which had
the network and the touch screen off.

The volume changes at once. The phone, the touch screen, the network and
the encoding apply when the game starts again: use **Restart** on its tile.

## Phone profiles

A phone profile is the phone a game believes it runs on: screen size, the
`microedition.platform` string, key codes, whether the screen takes touch,
the memory it reports and its font sizes. Many games check these and
refuse to start, or draw wrongly, on a phone they do not know.

FastEmu ships these profiles:

| Profile | Id | Screen | Touch | Key codes |
| --- | --- | --- | --- | --- |
| Generic 240x320 (the default) | `generic-240x320` | 240x320 | no | Nokia |
| Generic 320x240 (landscape) | `generic-320x240` | 320x240 | no | Nokia |
| Generic 240x400 (touch) | `generic-240x400` | 240x400 | yes | Nokia |
| Generic 400x240 (landscape touch) | `generic-400x240` | 400x240 | yes | Nokia |
| Generic 360x640 (touch) | `generic-360x640` | 360x640 | yes | Nokia |
| Nokia Series 40 128x160 | `nokia-s40-128x160` | 128x160 | no | Nokia |
| Nokia Series 60 176x208 | `nokia-s60-176x208` | 176x208 | no | Nokia |
| Sony Ericsson 176x220 | `sonyericsson-176x220` | 176x220 | no | Nokia |
| Siemens 132x176 | `siemens-132x176` | 132x176 | no | Siemens |
| Motorola 176x220 | `motorola-176x220` | 176x220 | no | Motorola |
| Samsung 176x220 | `samsung-176x220` | 176x220 | no | Nokia |
| LG 176x220 | `lg-176x220` | 176x220 | no | LG |

If a game looks too small or too large, try a profile that matches the
screen size it was made for. The game's name or its download page often
says which phone it targets. A landscape game whose windows run off both
sides of the 320x240 screen was likely made for 400x240. Games that are played by touch need a touch
screen: on the others, clicks and taps on the screen do not reach the
game. Every game you add has **Touch screen** on in its settings, so its
phone takes touch at any screen size, as a 320x240 touch game needs.
Turn it off for a game that shows touch controls you do not want. The
ids are what `fastemu run --profile` takes; `--touch` adds the touch
screen there.

## The screen size a game declares

When you add a game, FastEmu reads the screen size its JAD and manifest
declare. If a built-in profile has exactly that size, the game starts on
that phone. When several profiles share a size, the first in the table
above wins. A size no profile has changes nothing: the game keeps the
app's default phone.

FastEmu reads these attributes:

- `Nokia-MIDlet-Original-Display-Size: <width>,<height>`, for example
  `176,208`. Nokia defines it as the resolution the MIDlet was designed
  for (Nokia's Java Developer's Library, "JAD and JAR manifest
  attributes", S60 3rd Edition and later, as reproduced at
  <https://wupp.cc/2011/02/20/nokia-jad-and-jar-manifest-attributes/>).
- `LGE-MIDlet-Width` and `LGE-MIDlet-Height`, each a number, as LG phones'
  suites carry them. No LG document was found: the names come from suites
  in the wild and community posts, such as the Stack Overflow question
  "how to remove virtual keypad from games apps". The Nokia attribute wins
  when a game has both.

`Nokia-MIDlet-Target-Display-Size` is not read. It is the size a phone
scales the game to, not the size the game was made for. A value that is
not two whole numbers from 1 to 4096 is ignored. Attribute names are
matched without regard to case.

The game's settings panel says which phone it has and why, for example
"Phone: Generic 360x640 (touch), the game declares 360x640". A phone you pick
in the panel always wins, and a game added before this version keeps the
phone it had, because only games added now remember a declared size. To go
back to the declared phone, pick **Size the game declares** in the list.

Touch needs no attribute here. `Nokia-MIDlet-On-Screen-Keypad` only says
whether a touch phone shows its on-screen keys, and `MIDlet-Touch-Support`
is a Samsung and LG flag from community posts, so neither is read.

## Vendor key codes

MIDP fixes the codes of the number keys but leaves the soft keys, arrow
keys and fire key to the phone maker. Games test for the codes of their
target phone. FastEmu has four sets:

| Key | Nokia and most others | Siemens | Motorola | LG |
| --- | --- | --- | --- | --- |
| Left soft | -6 | -1 | -21 | -202 |
| Right soft | -7 | -4 | -22 | -203 |
| Up | -1 | -59 | -1 | -1 |
| Down | -2 | -60 | -6 | -2 |
| Left | -3 | -61 | -2 | -3 |
| Right | -4 | -62 | -5 | -4 |
| Fire | -5 | -26 | -20 | -5 |
| Clear | -8 | -8 | -8 | -204 |
| Send | -10 | -10 | -10 | -10 |
| End | -11 | -11 | -11 | -11 |

If a game's menu does not respond to the soft keys or arrows, the
profile's key codes are the first thing to change.

## Encodings

**Text encoding** sets the `microedition.encoding` property, the character
set a game uses when it turns bytes into text and names none. The default
is `ISO-8859-1`, as on Nokia's phones. Games made for some regions expect
the encoding of their phones, for example `windows-1251` for Cyrillic text
or `Shift_JIS` for Japanese. If text shows as wrong characters, pick
another and restart the game.

## Network

Network access is on for every game you add, so online games connect.
Turn **Allow network access** off for a game that does not need it.
Every connection the game opens, HTTP, HTTPS, socket, secure socket or
datagram, then fails at once with an `IOException`, as on a phone with
no signal, and the game cannot listen for connections either. Nothing
reaches the network. A game with network access can send data out, so
turn it off for games you do not trust.

Network access means the whole network, not only the internet. A game
with network access can reach programs on your own computer, devices on
your local network and link-local addresses. It can also listen for
connections on every network interface of your computer, and learn your
computer's address on the local network.

Text messages are never sent, with or without network access. A game
that sends an SMS, often a paid one, is told the send failed, and the
attempt shows in its log.

This setting does not cover a web page the game asks to open. That
page opens in your browser, and only when you choose **Open**. Read the
whole address first: a game can put data in it.

## Where FastEmu keeps its files

| What | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Library and settings (`library.json`, `settings.json`) | `%APPDATA%\FastEmu` | `~/Library/Application Support/FastEmu` | `~/.config/fastemu` |
| Saves | `%APPDATA%\FastEmu\games` | `~/Library/Application Support/FastEmu/games` | `~/.local/share/fastemu/games` |
| Screenshots | `Pictures\FastEmu` | `~/Pictures/FastEmu` | `~/Pictures/FastEmu` |

Each game's saves are in a folder named after its number in the library,
with one folder per running copy inside: `games/3/0` is the first copy of
game 3, `games/3/1` the second copy running beside it. The record stores
are in its `rms` folder. Where the system names no Pictures folder,
screenshots go to a `screenshots` folder beside `games`.

Removing a game from the library keeps its saves, and so does losing
`library.json`. A game added later always gets a number above every
folder in `games`, so it never finds the saves of an older game. The
saves of games the library no longer lists stay where they are until you
delete their folders.

A damaged `library.json` or `settings.json` is reported in the window
and set aside as `library.json.broken` or `settings.json.broken`, and
the defaults are used. One that cannot be read at all is reported and
left where it is.

On Android the library, settings, saves and the app's copies of games are
in the app's private storage, and screenshots in
`Android/data/io.github.fzn0x.fastemu/files/screenshots` on the shared
storage.

## Messages on the terminal

The desktop app prints its warnings to the terminal it was started from.
Set `FASTEMU_LOG` to `info` or `debug` for more, or to `off` for none.
`fastemu --mock` starts test patterns instead of games, for working on the
window itself.
