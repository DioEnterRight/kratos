package app.kratos.mobile.brain

import java.math.BigDecimal
import java.math.MathContext
import java.math.RoundingMode

/** Offline arithmetic: "what is 12 x 7", "15% of 240", "90 divided by 4 kitna hota hai". */
object Calculator {
    fun parse(text: String): LocalAction.Calc? {
        if (text.length > 80) return null
        var e = asciiDigits(text).trim().trimEnd('?', '=', '.', ' ')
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
        val shown = text.trim().trimEnd('?', '=', ' ')
        val v = try { p.expr() } catch (_: ArithmeticException) { return LocalAction.Calc(shown, "I cannot divide by zero.") }
        if (v == null || p.i != e.length) return null
        // what a division leaves behind far to the right is not part of the answer
        val r = v.setScale(28, RoundingMode.HALF_EVEN).round(MathContext(10))
        val result = if (r.signum() == 0) "0" else r.stripTrailingZeros().toPlainString()
        return LocalAction.Calc(shown, "$result.")
    }

    /** Decimal arithmetic: in binary, 0.3 - 0.2 - 0.1 is not zero. Dividing by zero throws. */
    private class Parser(private val s: String) {
        var i = 0

        fun expr(): BigDecimal? {
            var v = term() ?: return null
            while (i < s.length && (s[i] == '+' || s[i] == '-')) {
                val op = s[i++]
                val r = term() ?: return null
                v = if (op == '+') v.add(r, MathContext.DECIMAL128) else v.subtract(r, MathContext.DECIMAL128)
            }
            return v
        }

        private fun term(): BigDecimal? {
            var v = factor() ?: return null
            while (i < s.length && (s[i] == '*' || s[i] == '/')) {
                val op = s[i++]
                val r = factor() ?: return null
                v = if (op == '*') v.multiply(r, MathContext.DECIMAL128) else v.divide(r, MathContext.DECIMAL128)
            }
            return v
        }

        private fun factor(): BigDecimal? {
            if (i < s.length && s[i] == '-') { i++; return factor()?.negate() }
            if (i < s.length && s[i] == '(') {
                i++
                val v = expr() ?: return null
                if (i >= s.length || s[i] != ')') return null
                i++
                return v
            }
            val start = i
            while (i < s.length && (s[i].isDigit() || s[i] == '.')) i++
            return s.substring(start, i).toBigDecimalOrNull()
        }
    }
}
