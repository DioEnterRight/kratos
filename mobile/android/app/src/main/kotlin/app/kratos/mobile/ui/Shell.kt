package app.kratos.mobile.ui

import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.unit.dp

const val TAB_HOME = 0
const val TAB_PC = 1
const val TAB_SETTINGS = 2

/** Stop, wherever the person is. Null while nothing runs. */
class StopControl(val onStop: () -> Unit, val onHold: (() -> Unit)?)

/** The frame around every screen: the page, Stop while something runs, and the three tabs. */
@Composable
fun Shell(tab: Int, onTab: (Int) -> Unit, stop: StopControl?, back: () -> Float = { 0f }, page: @Composable (Int) -> Unit) {
    val screens = rememberSaveableStateHolder()
    val typing = WindowInsets.ime.getBottom(LocalDensity.current) > 0
    Column(Modifier.fillMaxSize().background(K.bg).windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Horizontal)).imePadding()) {
        Box(Modifier.weight(1f).graphicsLayer { val k = 1f - 0.06f * back(); scaleX = k; scaleY = k; alpha = 1f - 0.4f * back() }) {
            AnimatedContent(tab, transitionSpec = { fadeIn(tween(180)) togetherWith fadeOut(tween(120)) }, label = "screen") { t ->
                // each screen keeps its typed text and scroll position while another is shown
                screens.SaveableStateProvider(t) { page(t) }
            }
        }
        // Home has Stop in place of its microphone
        AnimatedVisibility(stop != null && tab != TAB_HOME, enter = fadeIn(tween(160)) + expandVertically(tween(200)), exit = fadeOut(tween(120)) + shrinkVertically(tween(180))) {
            StopButton(
                { stop?.onStop?.invoke() }, stop?.onHold,
                Modifier.fillMaxWidth().padding(horizontal = 20.dp, vertical = 8.dp).heightIn(min = 56.dp),
                hint = if (stop?.onHold != null) "Hold for a hard stop" else null,
            )
        }
        if (!typing) {
            HorizontalDivider(color = K.hairline)
            NavigationBar(containerColor = K.bg, tonalElevation = 0.dp) {
                val a = LocalAccent.current
                for ((label, glyph, i) in listOf(Triple("Home", Glyph.Home, TAB_HOME), Triple("PC", Glyph.Pc, TAB_PC), Triple("Settings", Glyph.Sliders, TAB_SETTINGS))) {
                    val on = tab == i
                    NavigationBarItem(
                        selected = on, onClick = { onTab(i) },
                        icon = { GlyphIcon(glyph, if (on) a else K.sub, 24.dp) },
                        label = { Text(label, style = T.tiny, maxLines = 1) },
                        colors = NavigationBarItemDefaults.colors(
                            indicatorColor = a.copy(alpha = 0.16f), selectedTextColor = K.text, unselectedTextColor = K.sub, selectedIconColor = a, unselectedIconColor = K.sub,
                        ),
                    )
                }
            }
        }
    }
}
