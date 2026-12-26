<p align="center">
  <img src="docs/images/logo.png" width="104" alt="vibro logo">
</p>

<h1 align="center">vibro</h1>

<p align="center">
  <b>Feel your games and your music in your hands.</b><br>
  Turns what your PC plays into real DualSense haptics, not just a buzz.
</p>

<p align="center">
  <a href="https://github.com/brnbtt/vibro/releases/latest/download/vibro.exe"><img alt="Download for Windows" src="https://img.shields.io/badge/download-for%20Windows-ffffff?style=for-the-badge&labelColor=111111"></a>
</p>

<p align="center">
  <a href="https://github.com/brnbtt/vibro/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/brnbtt/vibro?style=flat-square&color=333333&label=release"></a>
  <img alt="Windows 10 and 11" src="https://img.shields.io/badge/Windows-10%20%7C%2011-333333?style=flat-square">
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-333333?style=flat-square"></a>
</p>

<p align="center">
  <img src="docs/images/demo.gif" width="400" alt="The vibro window: every slider is a string that shakes, first with a game and then with music">
</p>

*vibro* (Italian for "I vibrate") listens to your game and plays it through the controller's motors.
Slams thump, thunder cracks and then rolls, fire crackles, and sounds on the left are felt on the
left. Music has a mode of its own, where every kick, snare and bass note feels different, right on
the beat.

## What you need

- A **DualSense**, the PlayStation 5 controller, connected with a **USB cable**. Over Bluetooth,
  Windows can't reach these motors. The DualSense Edge should work too, but nobody has tried it yet.
- **Windows 10 or 11**.

> [!IMPORTANT]
> This is an early version. So far it's been tried on one PC, with Windows 11 and one controller. If
> something doesn't work on yours, please [tell me](https://github.com/brnbtt/vibro/issues).

## Install

1. **[Download vibro.exe](https://github.com/brnbtt/vibro/releases/latest/download/vibro.exe)**
   (about 5 MB).
2. Open it and press **install**. No admin rights needed, and it takes a couple of seconds.
3. Connect the controller with its cable. You can delete the file you downloaded.

> [!NOTE]
> vibro isn't code-signed yet, so Windows may show **"Windows protected your PC"** the first
> time. Click **More info → Run anyway**. The app is open source, and you can read every line of it here.

## How to use it

### Games

vibro looks for Path of Exile by itself, and stops when you close it. For any other game, turn on
**all pc sound** under **app**: then you feel everything your PC plays.

Turn off vibration in the game's own options, so you only feel vibro.

### Music

Switch from **game** to **music** at the top, and play something in Spotify, Tidal, Deezer, Apple Music
or another music app. Every part of a song feels different:

- **kicks**: a deep thump.
- **snares**: a sharp crack for snares and claps, and light ticks for hi-hats.
- **bass**: a hum that follows the notes.
- **melody**: a soft texture from voices and instruments.

The motors need a moment to get moving. So vibro turns the music app down, and plays its sound itself,
about a tenth of a second later. That way you hear and feel every beat together.

> [!TIP]
> Wireless headphones add a delay of their own, which vibro can only guess. If the beat in your hands
> comes too late, move **sync** to the left. Too early? Move it to the right.

## Make it yours

Open **vibro** from the Start menu or its tray icon. Each slider is a string that shakes with what you
feel, and the buttons under **try it** let you feel changes right away. Changes save by themselves, and
**reset feel** puts everything back. Click a heading to fold it away.

For games, there's:

- **strength**: everything at once.
- **hits**: slams, explosions, lightning.
- **rumble**: long, low sounds. Turn it down if big fights feel like one long buzz.
- **detail**: crackles, sparks, vines.

<p align="center">
  <img src="docs/images/settings.png" width="400" alt="The vibro settings window in game mode">
</p>

## Why vibro

- **More than a rumble.** The DualSense can play sound through its motors. vibro uses that, so a slam
  and a spark feel nothing alike.
- **It's quick.** You feel a game's sound about 60 ms after Windows plays it, and most of that is the
  controller itself.
- **It stays away from the game.** vibro only listens to sound Windows is already playing. It never
  reads or changes the game's memory or files.
- **Private.** No account, no internet, no telemetry.

## Questions

<details>
<summary><b>I don't feel anything. What now?</b></summary>
<br>
<ul>
<li>Is the controller connected with a <b>cable</b>? Some cables only charge.</li>
<li>Press a button under <b>try it</b>. If you feel that, the controller is fine, and vibro just isn't
hearing your game: turn on <b>all pc sound</b> under <b>app</b>.</li>
<li>Does Windows play its sound <b>through the controller</b>? Pick your speakers or headphones in
Windows' sound settings instead.</li>
</ul>
</details>

<details>
<summary><b>My music app is silent. How do I get the sound back?</b></summary>
<br>
In music mode, vibro turns the app down and plays its sound itself. The app gets its volume back when
you pause vibro, switch to <b>game</b> or quit. If vibro ever crashes and the music stays silent, just
open vibro again.
</details>

<details>
<summary><b>Why isn't the music in my browser included?</b></summary>
<br>
Videos and calls would be delayed too. Use <b>all pc sound</b> in game mode for that.
</details>

<details>
<summary><b>Why do I feel my game's music, or other people?</b></summary>
<br>
vibro only knows what it hears, so music and other players' skills are felt too. Turning the game's
music down helps.
</details>

<details>
<summary><b>Can I still use the controller's speaker?</b></summary>
<br>
Not while vibro plays: it has the controller's sound to itself then.
</details>

<details>
<summary><b>Do I change the volume of the music app or of vibro?</b></summary>
<br>
Of the music app, in the Windows volume mixer, like always. Leave vibro itself at 100% there, or
you'll feel less.
</details>

<details>
<summary><b>How do I pause it?</b></summary>
<br>
Right-click the tray icon → <b>pause</b>, or flip the switch at the top of the window.
</details>

<details>
<summary><b>How do I uninstall it?</b></summary>
<br>
Switch vibro off first if it's in music mode, so your music app is back at its own volume. Then go to
<b>Settings → Apps → Installed apps → vibro → Uninstall</b>.
</details>

## Under the hood

Curious how it works, or want to build it yourself? See
**[how vibro works](docs/how-it-works.md)**.

## License

[MIT](LICENSE). vibro.exe also contains fonts and libraries made by others, listed in
[NOTICES.md](NOTICES.md).

vibro is an independent project. It isn't made, endorsed or supported by Sony, Spotify, Grinding Gear
Games or anyone else named here. DualSense and PlayStation are trademarks of Sony Interactive
Entertainment.
