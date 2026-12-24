package app.kratos.mobile.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.Text
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import app.kratos.mobile.link.PairingLink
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

/**
 * What pairing means, before it happens. The warning comes first, and with large text the button
 * waits until all of it has been on screen.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PairSheet(link: PairingLink, pairedWith: String?, samePc: Boolean, busy: Boolean, problem: String?, onPair: () -> Unit, onClose: () -> Unit) {
    val scroll = rememberScrollState()
    val atEnd by remember { derivedStateOf { scroll.maxValue != Int.MAX_VALUE && scroll.value >= scroll.maxValue - 12 } }
    var read by rememberSaveable { mutableStateOf(false) }
    LaunchedEffect(atEnd) { if (atEnd) read = true }
    ModalBottomSheet(onDismissRequest = onClose, sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true), containerColor = K.surface) {
        Column(Modifier.navigationBarsPadding()) {
            Box(Modifier.weight(1f, fill = false)) {
                Column(Modifier.verticalScroll(scroll).padding(horizontal = 24.dp).padding(bottom = 20.dp), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                    Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        GlyphIcon(Glyph.Shield, K.warn, 24.dp)
                        Text("Only continue if this is your PC and you have just asked it for the code.", color = K.text, style = T.label)
                    }
                    HorizontalDivider(color = K.hairline)
                    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                        Text("Pair with ${link.name}?", Modifier.semantics { heading() }, color = K.text, style = T.screen, maxLines = 3, overflow = TextOverflow.Ellipsis)
                        Text(link.hosts.joinToString("  "), color = K.sub, style = T.small)
                    }
                    if (samePc) Text("You are already paired with this PC. Pairing again renews the link.", color = K.sub, style = T.body)
                    else if (pairedWith != null) Text("This replaces the pairing with $pairedWith.", color = K.warn, style = T.body)
                    Text("From here you can give the PC tasks, see its screen and share the clipboard.", color = K.text, style = T.body)
                    Points(
                        "Your phone will be able to:",
                        listOf(
                            "Show notifications and read messages aloud", "Ring, set timers and alarms", "Use the torch, open apps, change the volume and read the battery level",
                            "Start calls (you press Call)", "Open links and use the clipboard. " + if (samePc) "These stay as you set them." else "These start switched off.",
                        ),
                        "You can switch each one off.",
                    )
                    Text("You can unpair at any time.", color = K.sub, style = T.body)
                }
                if (!read) Fade(top = false, Modifier.align(Alignment.BottomCenter), K.surface)
            }
            Column(Modifier.padding(horizontal = 24.dp, vertical = 12.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                if (problem != null) Text(problem, color = K.warn, style = T.small)
                else if (!read) Text("Scroll to the end to pair", color = K.sub, style = T.small, modifier = Modifier.align(Alignment.CenterHorizontally))
                Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    KButton("Cancel", onClose, Modifier.weight(1f), tone = Tone.Tonal)
                    KButton(if (busy) "Pairing" else "Pair", onPair, Modifier.weight(1f), enabled = read && !busy)
                }
            }
        }
    }
}

@Composable
private fun Points(title: String, points: List<String>, after: String? = null) {
    val a = LocalAccent.current
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(title, color = K.text, style = T.label)
        for (p in points) Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
            Box(Modifier.padding(top = 7.dp)) { Dot(a) }
            Text(p, color = K.sub, style = T.body)
        }
        if (after != null) Text(after, color = K.sub, style = T.body)
    }
}
