package app.kratos.mobile.link

/** How long to wait before the next try: 1 s, doubling to 30 s, and back to 1 s only after a link that worked. */
class Backoff(private val first: Long = 1_000L, private val most: Long = 30_000L) {
    private var next = first

    fun after(worked: Boolean): Long {
        if (worked) next = first
        val wait = next
        if (!worked) next = (next * 2).coerceAtMost(most)
        return wait
    }
}
