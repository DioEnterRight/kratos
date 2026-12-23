package app.kratos.mobile.ui

import android.graphics.Bitmap
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.gestures.rememberTransformableState
import androidx.compose.foundation.gestures.transformable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ColumnScope
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawingPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalWindowInfo
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.compose.ui.window.SecureFlagPolicy

/**
 * The PC screen, large: pinch or double-tap to look closer, refresh once or follow it live, and Stop
 * while the PC is working. Kept out of screenshots; only the debug showcase, which shows a drawing, lifts that.
 */
@Composable
fun ScreenViewer(shot: Bitmap, live: Boolean, status: String, stop: StopControl?, onLive: (Boolean) -> Unit, onRefresh: () -> Unit, onClose: () -> Unit, secure: Boolean = true) {
    Dialog(
        onDismissRequest = onClose,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false, securePolicy = if (secure) SecureFlagPolicy.SecureOn else SecureFlagPolicy.SecureOff),
    ) {
        val window = LocalWindowInfo.current.containerSize
        val wide = window.width > window.height
        val controls: @Composable ColumnScope.() -> Unit = {
            if (status.isNotEmpty()) Text(status, color = K.warn, style = T.small)
            ToggleRow("Follow live", "Refreshes every two seconds while this is open.", live, onLive)
            if (stop != null) StopButton(stop.onStop, stop.onHold, Modifier.fillMaxWidth().heightIn(min = 56.dp), hint = if (stop.onHold != null && !wide) "Hold for a hard stop" else null)
        }
        // the PC's screen is wide: on its side the phone gives the picture its full height, the controls stand beside it
        if (wide) Row(Modifier.fillMaxSize().background(K.bg).safeDrawingPadding()) {
            Zoomable(shot, Modifier.weight(1f).fillMaxHeight())
            Column(Modifier.width(232.dp).fillMaxHeight().verticalScroll(rememberScrollState()).padding(horizontal = 12.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
                    RoundButton(Glyph.Refresh, "Refresh", onRefresh)
                    RoundButton(Glyph.Close, "Close", onClose)
                }
                controls()
            }
        } else Column(Modifier.fillMaxSize().background(K.bg).safeDrawingPadding()) {
            Row(Modifier.fillMaxWidth().padding(horizontal = 12.dp, vertical = 8.dp), verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                RoundButton(Glyph.Close, "Close", onClose)
                Text("PC screen", color = K.text, style = T.title, modifier = Modifier.weight(1f).padding(start = 8.dp), maxLines = 1)
                RoundButton(Glyph.Refresh, "Refresh", onRefresh)
            }
            Zoomable(shot, Modifier.fillMaxWidth().weight(1f))
            Column(Modifier.padding(horizontal = 20.dp, vertical = 8.dp), verticalArrangement = Arrangement.spacedBy(8.dp), content = controls)
        }
    }
}

@Composable
private fun Zoomable(shot: Bitmap, modifier: Modifier) {
    var scale by remember { mutableFloatStateOf(1f) }
    var offset by remember { mutableStateOf(Offset.Zero) }
    var box by remember { mutableStateOf(IntSize.Zero) }
    fun held(at: Offset): Offset {
        val maxX = box.width * (scale - 1f) / 2f
        val maxY = box.height * (scale - 1f) / 2f
        return Offset(at.x.coerceIn(-maxX, maxX), at.y.coerceIn(-maxY, maxY))
    }
    val gestures = rememberTransformableState { zoom, pan, _ ->
        scale = (scale * zoom).coerceIn(1f, 5f)
        offset = held(offset + pan)
    }
    Box(
        modifier.clipToBounds().onSizeChanged { box = it; offset = held(offset) }
            .pointerInput(Unit) {
                detectTapGestures(onDoubleTap = { p ->
                    if (scale > 1f) { scale = 1f; offset = Offset.Zero } else {
                        scale = 2.5f
                        offset = held(Offset(box.width / 2f - p.x, box.height / 2f - p.y) * 2.5f)
                    }
                })
            }
            .transformable(gestures),
        contentAlignment = Alignment.Center,
    ) {
        Image(
            shot.asImageBitmap(), "PC screen",
            Modifier.fillMaxSize().graphicsLayer { scaleX = scale; scaleY = scale; translationX = offset.x; translationY = offset.y },
            contentScale = ContentScale.Fit,
        )
    }
}
