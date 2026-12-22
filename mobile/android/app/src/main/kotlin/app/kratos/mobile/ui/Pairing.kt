package app.kratos.mobile.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.unit.dp
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning

/** Scan or paste: the two ways to start pairing. The confirmation comes afterwards. */
@Composable
fun PairActions(onLink: (String) -> Unit) {
    val ctx = LocalContext.current
    val haptic = rememberHaptic()
    var paste by remember { mutableStateOf("") }
    var message by remember { mutableStateOf("") }
    val noScanner = "The camera scanner is not available on this phone. Paste the link instead."
    fun submit() {
        if (paste.isNotBlank()) { onLink(paste.trim()); paste = "" }
    }
    Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
        KButton("Scan the code", {
            haptic()
            message = ""
            try {
                val options = GmsBarcodeScannerOptions.Builder().setBarcodeFormats(Barcode.FORMAT_QR_CODE).build()
                GmsBarcodeScanning.getClient(ctx, options).startScan()
                    .addOnSuccessListener { code -> code.rawValue?.let(onLink) ?: run { message = "That code is not a KRATOS code." } }
                    .addOnFailureListener { message = noScanner }
            } catch (e: Exception) { message = noScanner }
        }, Modifier.fillMaxWidth(), glyph = Glyph.Qr)
        Field(paste, { paste = it }, "Or paste the pairing link", Modifier.fillMaxWidth(), action = ImeAction.Done, onDone = { submit() },
            trailing = if (paste.isBlank()) null else ({ RoundButton(Glyph.Send, "Pair with this link", { submit() }, filled = true) }))
        if (message.isNotEmpty()) Text(message, color = K.warn, style = T.small)
    }
}
