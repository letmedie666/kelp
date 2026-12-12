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

fun day(ms: Long): String {
    val cal = java.util.Calendar.getInstance()
    val year = cal.get(java.util.Calendar.YEAR)
    cal.timeInMillis = ms
    val locale = java.util.Locale.getDefault()
    val skeleton = if (cal.get(java.util.Calendar.YEAR) == year) "dMMMM" else "dMMMMyyyy"
    return java.text.SimpleDateFormat(android.text.format.DateFormat.getBestDateTimePattern(locale, skeleton), locale).format(cal.time)
}

/** Why the plan does not work any more; null while it does. */
fun planProblem(i: SubInfo): String? = when {
    i.expired -> t(R.string.plan_over, day(i.expire * 1000))
    i.outOfTraffic && i.renews && i.expire > 0 -> t(R.string.plan_out_renews, day(i.expire * 1000))
    i.outOfTraffic -> t(R.string.plan_out)
    else -> null
}
