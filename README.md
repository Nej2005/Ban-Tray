# Ban-Tray

**See how much AI quota you have left, right beside your Windows clock.**

Ban-Tray shows what is left of your Codex, Antigravity and Claude Code limits, for every account you use.

## See it in 20 seconds


https://github.com/user-attachments/assets/fc3cea92-dac3-41c3-932f-90c9b956f3d0


## Get started

### Before you start

You need 64-bit Windows (tested on Windows 11), and the command-line tool for each service you want to track:

- [Codex CLI](https://learn.chatgpt.com/docs/codex/cli)
- [Antigravity CLI](https://antigravity.google/docs/getting-started?tab=cli)
- [Claude Code](https://code.claude.com/docs/en/quickstart) (use its Windows installer, not npm)

Sign in to each one. Then open a new terminal and check that `codex`, `agy` or `claude` starts. If it doesn't, Ban-Tray can't find it either.

### Install

1. **[Download ban-tray.exe](https://github.com/Nej2005/Ban-Tray/releases/latest/download/ban-tray.exe)** and move it to a folder you will keep. If your browser warns you, choose **Keep**.
2. Open it. If Windows says it protected your PC, click **More info**, then **Run anyway**. Windows shows this for new apps that are not signed.
3. Find the **BT** icon beside the clock. It may be hidden under the **^** arrow.

Don't use one of the three? Click the icon, right-click that tab and choose **Remove account**.

## Use it

- **Point at the icon** to see every account at once.
- **Click the icon** to see each limit and when it resets.
- **Watch the icon.** It flips from black to white when an account has 15% or less left.

**Claude works a little differently.** Its numbers only update when you type `/usage` in Claude Code, and they count toward the icon for 20 minutes after that.

## Add another account

1. Click **Add account**, then **Sign in to** Codex, Antigravity or Claude.
2. Sign in on the page that opens in your browser. Check that it shows the account you want to add.
3. Finish in Ban-Tray:
   - **Codex:** nothing more to do.
   - **Antigravity:** copy the code from the page, paste it into Ban-Tray and press Enter.
   - **Claude:** click **Open Claude Code** and type `/usage`. Then click the **BT** icon and press **R**.

Your other accounts stay signed in.

## Shortcuts

These work while the panel is open.

| Key | What it does |
| --- | --- |
| **←** **→** | Switch accounts |
| **R** | Refresh |
| **T** | Light or dark |
| **F2** | Rename the account |
| **Del** | Remove the account (it asks first) |
| **A** | Open the menu |
| **Esc** | Close |

## Good to know

- **Open it with Windows:** click **⋯**, then **Start with Windows**.
- **Open it again after quitting:** press the Windows key and type **Ban-Tray**.
- **It is light:** it checks every 15 minutes while you use your PC, and checking uses no quota.
- **It is private:** it never keeps or sends your passwords or tokens. Accounts you add keep their sign-in in `%LOCALAPPDATA%\Ban-Tray\profiles`, so don't share that folder.
- **Extra Antigravity accounts** rely on something Google does not document, so an Antigravity update could break them.

## Build it yourself

You need [Rust](https://rustup.rs) and the Microsoft C++ build tools.

```powershell
git clone https://github.com/Nej2005/Ban-Tray.git
cd Ban-Tray
cargo build --release --locked
.\target\release\ban-tray.exe --open
```

## License

© 2026 Jenny Hernandez. All rights reserved. Ban-Tray is free to use, but please don't copy or reuse the code. See [LICENSE](LICENSE).

The text uses the [Inter](https://github.com/rsms/inter) font, under the [SIL Open Font License](assets/Inter-OFL.txt).
