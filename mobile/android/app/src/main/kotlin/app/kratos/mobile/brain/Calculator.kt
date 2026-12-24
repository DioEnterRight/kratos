package app.kratos.mobile.brain

import java.math.BigDecimal
import java.math.MathContext

/** Offline arithmetic: "what is 12 x 7", "15% of 240", "90 divided by 4 kitna hota hai". */
object Calculator {
    fun parse(text: String): LocalAction.Calc? {
        if (text.length > 80) return null
        var e = text.trim().trimEnd('?', '=', '.', ' ')
            .replace(Regex("^(?:what(?:'s| is)|calculate|solve|compute|how much is)\\s+"), "")
            .replace(Regex("\\s+(?:kitna(?: hota)?(?: hai)?|equals?)$"), "")
            .replace(Regex("(\\d+(?:\\.\\d+)?)\\s*(?:%|percent)\\s+of\\s+"), "$1/100*")
            .replace(Regex("\\bplus\\b"), "+")
            .replace(Regex("\\bminus\\b"), "-")
            .replace(Regex("\\b(?:times|multiplied by|into|guna)\\b"), "*")
            .replace(Regex("\\bdivided by\\b"), "/")
            .replace('×', '*').replace('÷', '/')
            .replace(Regex("(?<=[\\d)])\\s*x\\s*(?=[\\d(])"), "*")
        e = e.replace(" ", "")
        if (!Regex("[\\d.+\\-*/()]+").matches(e) || !Regex("\\d\\)*[+\\-*/]\\(*-?\\d").containsMatchIn(e)) return null
        val p = Parser(e)
        val v = p.expr() ?: return null
        if (p.i != e.length) return null
        val shown = text.trim().trimEnd('?', '=', ' ')
        if (!v.isFinite()) return LocalAction.Calc(shown, "I cannot divide by zero.")
        val result = BigDecimal(v).round(MathContext(10)).stripTrailingZeros().toPlainString()
        return LocalAction.Calc(shown, "$result.")
    }

    private class Parser(private val s: String) {
        var i = 0

        fun expr(): Double? {
            var v = term() ?: return null
            while (i < s.length && (s[i] == '+' || s[i] == '-')) {
                val op = s[i++]
                val r = term() ?: return null
                v = if (op == '+') v + r else v - r
            }
            return v
        }

        private fun term(): Double? {
            var v = factor() ?: return null
            while (i < s.length && (s[i] == '*' || s[i] == '/')) {
                val op = s[i++]
                val r = factor() ?: return null
                v = if (op == '*') v * r else v / r
            }
            return v
        }

        private fun factor(): Double? {
            if (i < s.length && s[i] == '-') { i++; return factor()?.let { -it } }
            if (i < s.length && s[i] == '(') {
                i++
                val v = expr() ?: return null
                if (i >= s.length || s[i] != ')') return null
                i++
                return v
            }
            val start = i
            while (i < s.length && (s[i].isDigit() || s[i] == '.')) i++
            return s.substring(start, i).toDoubleOrNull()
        }
    }
}
