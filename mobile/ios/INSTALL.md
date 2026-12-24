# Install KRATOS on an iPhone

iOS 17 or later. The CI build is an **unsigned** `kratos-ios-unsigned.ipa`, so iOS will not run it as downloaded. Sign it with your own Apple ID.

1. Download `kratos-ios-unsigned.ipa` and its `.sha256` from the latest release or the `kratos-ios` CI artifact. Check it with `shasum -a 256 -c kratos-ios-unsigned.ipa.sha256` (Windows: `Get-FileHash`).
2. Install it one of these ways:
   - **AltStore** (Windows or Mac): install AltServer on the computer, AltStore on the phone, then open the ipa in AltStore.
   - **Sideloadly** (Windows or Mac): drag the ipa in, enter your Apple ID, press Start.
   - **Xcode** (Mac, builds from source instead of using the ipa): `brew install xcodegen`, then `cd mobile/ios && xcodegen`, open `Kratos.xcodeproj`, pick your team under Signing and press Run.
3. On the phone, trust your Apple ID under Settings > General > VPN & Device Management, and turn on Developer Mode if asked.

A free Apple ID signs apps for **7 days** (3 apps at most), so re-sign before then. A paid developer account lasts a year.

## Pair with your PC

Open the **PC** tab, press **Pair a PC** and scan the code your PC shows. Both must be on the same network. Allow Local Network when asked.

- Timers, the torch and the other phone actions are on by default. The clipboard and opening links are off: turn them on under Settings > What your PC may do here. Pairing again switches them off.
- iOS pauses the link while KRATOS is in the background. It reconnects when you come back.
- Text you paste into KRATOS is treated as something to read, never as a command. Your PC gets it only if its KRATOS can keep the two apart; otherwise this iPhone answers with a Gemini key, or says that it cannot.
