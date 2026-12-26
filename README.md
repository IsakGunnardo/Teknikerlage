# Teknikerläget – program för Windows och Mac

Ett litet program som visar **Teknikerläget** från församlingens planeringsapp
(t.ex. https://forsamlingsplanering.se/teknik) och lägger **väggen** (projektorbilden)
i helskärm på rätt skärm automatiskt.

Byggt med [Tauri 2](https://tauri.app). Själva Teknikerläget hämtas från planeringsappen,
så det ser ut och fungerar exakt som på webben och uppdateras när webben uppdateras.

## Ladda ner

Under **Releases** i GitHub finns:

- **Windows:** `Unisono.-.Stage_<version>_x64-setup.exe`. Installeras för den inloggade användaren (inga adminrättigheter).
  Programmet är inte signerat än, så första gången visar Windows *Windows skyddade datorn* → **Mer information** → **Kör ändå**.
- **Mac:** `Unisono.-.Stage_<version>_aarch64.dmg` (Apple-chip) eller `_x64.dmg` (Intel). Dra programmet till Program. Första gången: högerklicka → **Öppna**.

## Använda

1. Första gången: skriv in församlingens adress (t.ex. `forsamlingsplanering.se`) och tryck **Anslut**. Logga in som vanligt.
2. Öppna väggen med knappen i Teknikerläget, menyn **Väggen → Öppna väggen** eller **Ctrl+Shift+P**.
   Med två skärmar hamnar väggen i helskärm på den andra skärmen (eller den du valt i inställningarna).
   Med bara en skärm visas den i ett vanligt fönster.
3. **Inställningar** (Ctrl+,): församlingar, vilken skärm som är väggen, starta med datorn, starta i helskärm.

Kortkommandon: Ctrl+, inställningar · Ctrl+R ladda om · F11 helskärm · Ctrl+Shift+P öppna väggen · Ctrl+Q avsluta
(på Mac: Cmd i stället för Ctrl).

## Utveckla

```bash
npm install
npm run tauri dev      # starta lokalt
npm run tauri build    # bygg installationsfil för den egna datorn
```

Kräver Rust och Node. På Mac även Xcode Command Line Tools; på Windows Visual Studio Build Tools och WebView2 (finns i Windows 10/11).

- `src-tauri/src/lib.rs` – fönster, väggen, skärmar, meny och inställningar
- `ui/installningar.html` – inställningssidan
- `ui/skarm.html` – siffran som visas vid *Identifiera skärmar*

Inställningarna sparas i `installningar.json` i programmets mapp
(Windows: `%APPDATA%\se.forsamlingsplanering.tekniker`, Mac: `~/Library/Application Support/se.forsamlingsplanering.tekniker`).

## Säkerhet

- Huvudfönstret får bara visa den valda församlingens adress. Andra länkar öppnas i webbläsaren.
- Församlingens webbsida får inga rättigheter i programmet. Bara programmets egna sidor (inställningarna) kan anropa det.
- Inloggningen sparas av webbmotorn, en per församling, precis som i en webbläsare.

## Version 0.4.0

- Teknikerläget har den nya designen (ordning – bilder – väggen, bibliotek med flikar). Den kommer från planeringsappen, så den syns direkt mot församlingar på nätet.
- Den inbyggda motorn (Den här datorn, utan internet) byggs nu från forsamlingsplanering-flerforsamling, så att den ser likadan ut.
- Programmets egna sidor (inställningar, start, identifiera skärmar) har samma mörkgröna färger, och fönstren blinkar inte vitt när de laddar.

## Nästa steg (plan)

- Automatiska uppdateringar av programmet.
- Signering (slipper varningsrutan i Windows).
- Helt fristående läge: gudstjänsterna sparas lokalt via parkoppling, så att allt fungerar utan nät.

## Uppdateringar i programmet (från 0.4.1)

Kugghjulet → Programmet → Sök efter uppdateringar (eller Arkiv → Sök efter uppdateringar …) hämtar
`latest.json` från senaste releasen, kontrollerar signaturen mot den publika nyckeln i `tauri.conf.json`
och installerar den nya versionen. För att releaser ska få uppdateringsfiler behövs hemligheten
`TAURI_SIGNING_PRIVATE_KEY` i repot (och `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` om nyckeln har lösenord).
Höj versionen i `tauri.conf.json` och `Cargo.toml` för varje ny version, annars hittar programmet ingen uppdatering. Skriv vad som är nytt i `NYHETER.md` (vanlig text, en rad per nyhet): det blir releasetexten och visas i programmets uppdateringsfönster.
