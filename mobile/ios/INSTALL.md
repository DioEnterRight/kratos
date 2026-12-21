# Install KRATOS on an iPhone

The CI build is an **unsigned** `kratos-ios-unsigned.ipa`. iOS will not run it as is: sign it with your own Apple ID.

1. Download `kratos-ios-unsigned.ipa` (and `.sha256`) from the latest release or the `kratos-ios` CI artifact. Check `shasum -a 256`.
2. Sideload with one of:
   - **Xcode** (Mac): Window > Devices and Simulators, add the iPhone, drag the ipa in after re-signing, or build `mobile/ios` yourself with your team.
   - **AltStore** (Windows/Mac): install AltServer on the PC, then AltStore on the phone, then open the ipa in AltStore.
   - **Sideloadly** (Windows/Mac): drag the ipa in, enter your Apple ID, press Start.
3. On the phone: Settings > General > VPN & Device Management > trust your Apple ID. Enable Developer Mode if asked.

A free Apple ID signs apps for **7 days** (3 apps max). Re-sign before it expires. A paid developer account lasts a year.

Pairing: Settings > Pair a PC, scan the QR on the PC (same Wi-Fi). Allow Local Network when asked.
