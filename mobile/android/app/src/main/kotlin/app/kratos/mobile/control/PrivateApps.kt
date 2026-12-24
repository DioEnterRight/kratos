package app.kratos.mobile.control

/** Banking, payment and password apps: their screens never leave the phone and are never touched. */
object PrivateApps {
    /** Apps whose name does not give them away. */
    private val packages = setOf(
        "com.google.android.apps.nbu.paisa.user", "com.google.android.apps.walletnfcrel", "com.samsung.android.spay", "com.samsung.android.spaymini",
        "com.samsung.android.samsungpass", "com.samsung.android.authfw", "com.dreamplug.androidapp", "in.org.npci.upiapp", "com.csam.icici.bank.imobile",
        "com.snapwork.hdfc", "com.sbi.lotusintouch", "com.sbi.sbifreedomplus", "com.nextbillion.groww", "com.zerodha.kite3", "com.zerodha.coin", "in.upstox.app",
        "com.msf.angelmobile", "com.transferwise.android", "com.revolut.revolut", "com.squareup.cash", "com.venmo", "de.number26.android", "co.uk.getmondo",
        "com.chase.sig.android", "com.konylabs.capitalone", "com.robinhood.android", "io.metamask", "com.wallet.crypto.trustapp", "org.toshi",
        "com.x8bit.bitwarden", "com.agilebits.onepassword", "com.onepassword.android", "com.callpod.android_apps.keeper", "com.siber.roboform", "proton.android.pass",
        "com.google.android.apps.authenticator2", "com.azure.authenticator", "com.authy.authy", "com.twofasapp", "com.beemdevelopment.aegis", "com.duosecurity.duomobile",
    )
    private val words = setOf(
        "upi", "bhim", "netbanking", "wallet", "paytm", "phonepe", "gpay", "mobikwik", "freecharge", "paypal", "venmo", "zelle", "coinbase", "binance", "metamask",
        "password", "passwords", "passwort", "passkeys", "authenticator", "lastpass", "bitwarden", "1password", "onepassword", "dashlane", "enpass", "nordpass", "roboform",
    )
    private val within = listOf("bank", "keepass", "sparkasse")
    /** "bank" is in these too. */
    private val harmless = setOf("powerbank", "foodbank", "databank")

    fun hides(pkg: String, label: String): Boolean {
        val p = pkg.lowercase()
        if (p in packages) return true
        val parts = "$p $label".lowercase().split(Regex("[^\\p{L}\\p{N}]+")).filter { it.isNotEmpty() && it !in harmless }
        return parts.any { w -> w in words || within.any { it in w } }
    }
}
