package app.kelp.client

fun mbit(bps: Double): String = when {
    bps >= 10e6 -> t(R.string.u_mbps0, bps / 1e6)
    bps >= 1e6 -> t(R.string.u_mbps1, bps / 1e6)
    else -> t(R.string.u_kbps, bps / 1e3)
}

fun bytes(b: Long): String = when {
    b >= 1L shl 40 -> t(R.string.u_tb, b / 1099511627776.0)
    b >= 1L shl 30 -> t(R.string.u_gb, b / 1073741824.0)
    b >= 1L shl 20 -> t(R.string.u_mb, b / 1048576.0)
    else -> t(R.string.u_kb, b / 1024.0)
}

/** "10 GB" rather than "10.00 GB". */
fun wholeBytes(b: Long): String = bytes(b).replace(Regex("[.,]0+(?=\\D)"), "")

/** "1:02:03" */
fun elapsed(ms: Long): String {
    val s = (ms / 1000).coerceAtLeast(0)
    return "%d:%02d:%02d".format(s / 3600, (s / 60) % 60, s % 60)
}

/** "2 January", with the year when it is another one. */
fun day(ms: Long): String {
    val cal = java.util.Calendar.getInstance()
    val year = cal.get(java.util.Calendar.YEAR)
    cal.timeInMillis = ms
    val locale = java.util.Locale.getDefault()
    val skeleton = if (cal.get(java.util.Calendar.YEAR) == year) "dMMMM" else "dMMMMyyyy"
    return java.text.SimpleDateFormat(android.text.format.DateFormat.getBestDateTimePattern(locale, skeleton), locale).format(cal.time)
}

/** Time for today, the day for anything older. */
fun moment(ms: Long): String =
    if (android.text.format.DateUtils.isToday(ms)) t(R.string.at_time, java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT).format(java.util.Date(ms)))
    else day(ms)

/** Short, for a line that must fit: "14:30" today, "21 дек." on another day. */
fun shortMoment(ms: Long): String {
    val loc = KelpApp.ctx.resources.configuration.locales[0]
    val d = java.util.Date(ms)
    return if (android.text.format.DateUtils.isToday(ms)) java.text.DateFormat.getTimeInstance(java.text.DateFormat.SHORT, loc).format(d)
    else java.text.SimpleDateFormat(android.text.format.DateFormat.getBestDateTimePattern(loc, "dMMM"), loc).format(d)
}

/** Why the plan does not work any more; null while it does. */
fun planProblem(i: SubInfo): String? = when {
    i.expired -> t(R.string.plan_over, day(i.expire * 1000))
    i.outOfTraffic && i.renews && i.expire > 0 -> t(R.string.plan_out_renews, day(i.expire * 1000))
    i.outOfTraffic -> t(R.string.plan_out)
    else -> null
}

/** What went wrong, in words that say what to do. The engine names the cause in brackets: "... [timeout]: ...". */
fun explain(reason: String): String {
    val cause = Regex("\\[(\\w+)]").find(reason)?.groupValues?.get(1)
    // it worked and then stopped: the cause matters less than where the phone is now
    if (reason.startsWith("no connection")) return t(R.string.err_lost)
    return t(
        when (cause) {
            "offline" -> R.string.err_offline
            "keys" -> R.string.err_keys
            "dns" -> R.string.err_dns
            "timeout" -> R.string.err_server
            "refused" -> R.string.err_refused
            "certificate" -> R.string.err_certificate
            "closed", "tls" -> R.string.err_closed
            "permission" -> R.string.err_permission
            "revoked" -> R.string.err_revoked
            "rtc" -> R.string.err_rtc
            else -> R.string.err_generic
        }
    )
}
