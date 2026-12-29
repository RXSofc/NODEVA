package com.nodeva.app

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.provider.Settings
import android.view.View
import android.view.animation.LinearInterpolator
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.max
import kotlin.math.min
import kotlin.math.sin

/**
 * Dot-matrix live monitoring (rc.3, Ariiq's DEERFLOW reference):
 * premium dotted visuals in the Holst palette — cream/sage/sand dots
 * on navy, warm sand accent only. Every dot is drawn as a tiny sphere
 * (soft shadow offset + base + cream highlight) for a lightweight 3D
 * feel; ring gauges vary dot size by a slow depth phase so the ring
 * reads like a torus. Dot counts are bounded (ring 96, chart grid
 * 72x21 max, bar 216) and animation only runs while attached/visible.
 * rc.4: denser, smaller dots per Ariiq's phone screenshot — the
 * rc.3 grid read sparse/empty, especially the network waveform.
 * Values are the real telemetry from [Telemetry] — nulls stay gaps /
 * n/a, never fabricated. Reduced motion (animator scale 0) disables
 * interpolation and the ring shimmer.
 */

private fun withAlpha(color: Int, alpha: Int): Int =
    Color.argb(alpha.coerceIn(0, 255), Color.red(color), Color.green(color), Color.blue(color))

private fun lerpColor(a: Int, b: Int, t: Float): Int {
    val tt = t.coerceIn(0f, 1f)
    return Color.rgb(
        (Color.red(a) + (Color.red(b) - Color.red(a)) * tt).toInt(),
        (Color.green(a) + (Color.green(b) - Color.green(a)) * tt).toInt(),
        (Color.blue(a) + (Color.blue(b) - Color.blue(a)) * tt).toInt()
    )
}

private val dotPaint = Paint(Paint.ANTI_ALIAS_FLAG)

/** One spherical dot: shadow, base, highlight. */
private fun drawSphereDot(
    canvas: Canvas, x: Float, y: Float, r: Float,
    color: Int, alpha: Int = 255, palette: Palette
) {
    if (r <= 0.4f) return
    dotPaint.style = Paint.Style.FILL
    // Soft drop shadow (depth cue), tokenised in Theme.kt.
    dotPaint.color = withAlpha(palette.dotShadow,
        (alpha * 0.45f).toInt())
    canvas.drawCircle(x + r * 0.38f, y + r * 0.5f, r * 0.92f, dotPaint)
    // Base sphere.
    dotPaint.color = withAlpha(color, alpha)
    canvas.drawCircle(x, y, r, dotPaint)
    // Specular highlight, upper-left.
    dotPaint.color = withAlpha(palette.dotHighlight, (alpha * 0.75f).toInt())
    canvas.drawCircle(x - r * 0.34f, y - r * 0.36f, r * 0.34f, dotPaint)
}

private fun motionScale(ctx: Context): Float = try {
    Settings.Global.getFloat(
        ctx.contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f)
} catch (e: Exception) { 1f }

/**
 * Dot-matrix history chart. AREA mode: columns of dots filled up to
 * the value (CPU/RAM). WAVE mode: first series rises above the centre
 * line, second hangs below it (network down/up waveform). Null
 * samples leave their column empty — a gap, not a zero.
 */
class DotChartView(
    ctx: Context,
    private val p: Palette,
    private val fixedMax: Float?,
    private val wave: Boolean,
    private val format: (Float) -> String
) : View(ctx) {

    init { isClickable = false; isFocusable = false }

    // rc.8: fixed desired size; without onMeasure the default
    // View measure stretches to the full AT_MOST spec (rc.7 bug).
    // Explicit layoutParams (EXACTLY) at call sites still win.
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        setMeasuredDimension(
            SwitchMeasure.resolve(context.dp(160),
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(context.dp(56),
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    private var display: List<Pair<Int, List<Float?>>> = emptyList()
    private var animator: ValueAnimator? = null
    /** Smoothed axis maximum (network): rises quickly toward a new
     *  peak, decays slowly, so the scale never jitters per sample. */
    private var displayedMax = 0f

    private val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = p.dim
        textSize = 10.5f * resources.displayMetrics.scaledDensity
        typeface = android.graphics.Typeface.MONOSPACE
    }

    /** Feed the next real sample. Interpolation runs across the
     *  whole poll period (rc.7) so movement is continuous between
     *  samples instead of a 320 ms hop then a frozen chart; the
     *  end state is exactly the measured series, nulls stay gaps. */
    fun setSeries(
        newSeries: List<Pair<Int, List<Float?>>>,
        periodMs: Long = 2000L
    ) {
        val from = display
        val scale = motionScale(context)
        animator?.cancel()
        if (scale == 0f || from.isEmpty() || !isShown) {
            display = newSeries
            invalidate()
            return
        }
        animator = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = (periodMs * scale).toLong().coerceIn(1, 5200)
            interpolator = android.view.animation.AccelerateDecelerateInterpolator()
            addUpdateListener { anim ->
                val t = anim.animatedValue as Float
                display = newSeries.mapIndexed { si, (color, values) ->
                    val old = from.getOrNull(si)?.second ?: values
                    color to values.mapIndexed { i, v ->
                        val o = old.getOrNull(i) ?: v
                        if (v == null || o == null) v else o + (v - o) * t
                    }
                }
                invalidate()
            }
            start()
        }
    }

    override fun onDetachedFromWindow() {
        animator?.cancel()
        super.onDetachedFromWindow()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0 || h <= 0) return
        val padT = labelPaint.textSize + 6f
        val padB = labelPaint.textSize + 5f
        val plotH = h - padT - padB
        // rc.4 density: twice the columns, ~twice the rows, smaller
        // dots — a fine continuous matrix instead of sparse blobs.
        val cols = 72
        val rows = if (wave) 21 else 17
        val cellW = w / cols
        val cellH = plotH / rows
        val rBase = min(cellW, cellH) * 0.30f

        var dataMax = 0f
        for ((_, values) in display) for (v in values) {
            if (v != null && v > dataMax) dataMax = v
        }
        val maxV: Float
        if (fixedMax != null) {
            maxV = fixedMax
            displayedMax = fixedMax
        } else {
            val target = (if (dataMax <= 0f) 1f else dataMax) * 1.15f
            displayedMax = when {
                displayedMax <= 0f -> target
                target > displayedMax ->
                    displayedMax + (target - displayedMax) * 0.55f
                else -> max(target, displayedMax * 0.94f)
            }
            maxV = displayedMax
        }
        // Minimal axis: peak scale top-left, history -> now below.
        canvas.drawText(format(dataMax.coerceAtLeast(0f)),
            2f, labelPaint.textSize, labelPaint)
        val axisY = h - 3f
        canvas.drawText("history", 2f, axisY, labelPaint)
        val nowLabel = "now"
        canvas.drawText(nowLabel,
            w - labelPaint.measureText(nowLabel) - 2f, axisY, labelPaint)

        // Faint empty-dot grid (the matrix everything sits on).
        for (c in 0 until cols) {
            val x = cellW * (c + 0.5f)
            for (row in 0 until rows) {
                val y = padT + cellH * (row + 0.5f)
                dotPaint.style = Paint.Style.FILL
                dotPaint.color = withAlpha(p.steel, if (p.dark) 34 else 44)
                canvas.drawCircle(x, y, rBase * 0.55f, dotPaint)
            }
        }

        display.forEachIndexed { si, (color, values) ->
            if (values.isEmpty()) return@forEachIndexed
            // Resample history across every column with linear
            // interpolation between samples, so the waveform is a
            // continuous dense line of dots even when the ring
            // buffer holds fewer samples than there are columns.
            // A null sample still leaves its neighbourhood a gap.
            for (c in 0 until cols) {
                val pos = if (cols <= 1 || values.size <= 1) 0f
                    else c.toFloat() / (cols - 1) * (values.size - 1)
                val i0 = pos.toInt().coerceIn(0, values.size - 1)
                val i1 = min(i0 + 1, values.size - 1)
                val a = values.getOrNull(i0) ?: continue
                val b = values.getOrNull(i1) ?: continue
                val v = a + (b - a) * (pos - i0)
                val frac = (v / maxV).coerceIn(0f, 1f)
                val x = cellW * (c + 0.5f)
                if (wave) {
                    val half = rows / 2
                    val filled = (frac * half).toInt()
                        .coerceIn(if (frac > 0f) 1 else 0, half)
                    for (k in 0 until filled) {
                        val row = if (si == 0) half - 1 - k else half + 1 + k
                        if (row !in 0 until rows) break
                        val y = padT + cellH * (row + 0.5f)
                        val top = k == filled - 1
                        drawSphereDot(canvas, x, y,
                            rBase * if (top) 1.18f else 1f,
                            if (top) p.sand else color,
                            if (top) 255 else 215, p)
                    }
                } else {
                    val filled = (frac * rows).toInt()
                        .coerceIn(if (frac > 0f) 1 else 0, rows)
                    for (k in 0 until filled) {
                        val row = rows - 1 - k
                        val y = padT + cellH * (row + 0.5f)
                        val top = k == filled - 1
                        // Depth: lower dots slightly dimmer/smaller.
                        val depth = 0.72f + 0.28f * (k.toFloat() / max(1, rows - 1))
                        drawSphereDot(canvas, x, y,
                            rBase * (if (top) 1.18f else depth),
                            if (top) p.sand else color,
                            if (top) 255 else (200 * depth).toInt(), p)
                    }
                }
            }
        }
    }
}

/**
 * Ring gauge of 96 spherical dots. Active arc = value %, colour
 * travelling accent -> sand; dot radius breathes with a slow depth
 * phase (torus feel) while attached. Null value = all dots faint.
 */
class DotRingView(
    ctx: Context,
    private val p: Palette,
    private val accent: Int
) : View(ctx) {

    init { isClickable = false; isFocusable = false }

    // rc.8: fixed desired size; without onMeasure the default
    // View measure stretches to the full AT_MOST spec (rc.7 bug).
    // Explicit layoutParams (EXACTLY) at call sites still win.
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        setMeasuredDimension(
            SwitchMeasure.resolve(context.dp(132),
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(context.dp(132),
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    var valuePct: Float? = null
        set(value) {
            field = value
            // Smooth metric transition between polls (rc.7): the
            // arc travels to the measured value, never past it.
            valueAnimator?.cancel()
            val target = value
            if (target == null || motionScale(context) == 0f || !isShown) {
                displayPct = target
                invalidate()
                return
            }
            val from = displayPct ?: 0f
            valueAnimator = ValueAnimator.ofFloat(from, target).apply {
                duration = 900
                interpolator =
                    android.view.animation.DecelerateInterpolator()
                addUpdateListener {
                    displayPct = it.animatedValue as Float
                    if (isShown) invalidate()
                }
                start()
            }
        }

    private var displayPct: Float? = null
    private var valueAnimator: ValueAnimator? = null
    private var phase = 0f
    private var shimmer: ValueAnimator? = null

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (motionScale(context) == 0f) return
        shimmer?.cancel()
        shimmer = ValueAnimator.ofFloat(0f, (2 * PI).toFloat()).apply {
            duration = 26000
            repeatCount = ValueAnimator.INFINITE
            interpolator = LinearInterpolator()
            addUpdateListener {
                phase = it.animatedValue as Float
                if (isShown) invalidate()
            }
            start()
        }
    }

    override fun onDetachedFromWindow() {
        shimmer?.cancel()
        shimmer = null
        valueAnimator?.cancel()
        super.onDetachedFromWindow()
    }

    override fun onWindowVisibilityChanged(visibility: Int) {
        super.onWindowVisibilityChanged(visibility)
        // Pause all ring animation while the window is not visible.
        if (visibility != VISIBLE) {
            shimmer?.pause()
            valueAnimator?.pause()
        } else {
            shimmer?.resume()
            valueAnimator?.resume()
        }
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0 || h <= 0) return
        val cx = w / 2f
        val cy = h / 2f
        val ringR = min(w, h) / 2f - 10f * resources.displayMetrics.density
        val dots = 96
        val active = displayPct?.let {
            (it.coerceIn(0f, 100f) / 100f * dots).toInt()
        } ?: 0
        val baseR = (2 * PI * ringR / dots).toFloat() * 0.34f
        for (i in 0 until dots) {
            val angle = -PI / 2 + 2 * PI * i / dots
            val x = cx + (ringR * cos(angle)).toFloat()
            val y = cy + (ringR * sin(angle)).toFloat()
            // Pseudo-3D depth: dots swell/shrink as the phase travels.
            val depth = 0.78f + 0.34f *
                (0.5f + 0.5f * sin(angle + phase).toFloat())
            if (i < active) {
                val t = if (dots <= 1) 0f else i.toFloat() / (dots - 1)
                val head = i == active - 1
                drawSphereDot(canvas, x, y,
                    baseR * depth * if (head) 1.45f else 1f,
                    if (head) p.sand else lerpColor(accent, p.sand, t * 0.85f),
                    255, p)
            } else {
                dotPaint.style = Paint.Style.FILL
                dotPaint.color = withAlpha(p.steel, if (p.dark) 52 else 66)
                canvas.drawCircle(x, y, baseR * depth * 0.72f, dotPaint)
            }
        }
    }
}

/** Storage as three dense rows of small dots; filled share = used %. */
class DotBarView(ctx: Context, private val p: Palette) : View(ctx) {
    var usedPct: Float? = null
        set(value) {
            field = value
            // Travel from the currently shown fill to the new
            // measured value (rc.7) instead of snapping per poll.
            if (value == null || motionScale(context) == 0f || !isShown) {
                displayPct = value
                invalidate()
                return
            }
            animateFill(displayPct ?: 0f, value.coerceIn(0f, 100f), 700)
        }

    private var displayPct: Float? = null
    private var fillAnimator: ValueAnimator? = null

    private fun fieldUsed(v: Float?) { usedPct = v }

    private fun animateFill(from: Float, target: Float, ms: Long) {
        fillAnimator?.cancel()
        fillAnimator = ValueAnimator.ofFloat(from, target).apply {
            duration = ms
            interpolator = android.view.animation.DecelerateInterpolator()
            addUpdateListener {
                displayPct = it.animatedValue as Float
                if (isShown) invalidate()
            }
            start()
        }
    }

    /** Animate the dot fill from empty to [pct] (rc.6 storage card).
     *  Reduced motion / detached = set instantly. Decor only:
     *  never clickable, never blocks a tap. */
    fun animateTo(pct: Float?) {
        fillAnimator?.cancel()
        if (pct == null || motionScale(context) <= 0f) {
            usedPct = pct
            return
        }
        val target = pct.coerceIn(0f, 100f)
        fieldUsed(target)
        displayPct = 0f
        if (isAttachedToWindow) animateFill(0f, target, 800)
        else addOnAttachStateChangeListener(
            object : OnAttachStateChangeListener {
                override fun onViewAttachedToWindow(v: View) {
                    v.removeOnAttachStateChangeListener(this)
                    animateFill(0f, target, 800)
                }
                override fun onViewDetachedFromWindow(v: View) {
                    fillAnimator?.cancel()
                }
            })
    }

    override fun onDetachedFromWindow() {
        fillAnimator?.cancel()
        super.onDetachedFromWindow()
    }

    init { isClickable = false; isFocusable = false }

    // rc.8: fixed desired size; without onMeasure the default
    // View measure stretches to the full AT_MOST spec (rc.7 bug).
    // Explicit layoutParams (EXACTLY) at call sites still win.
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        setMeasuredDimension(
            SwitchMeasure.resolve(context.dp(160),
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(context.dp(28),
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0 || h <= 0) return
        val cols = 72
        val rows = 3
        val cellW = w / cols
        val cellH = h / rows
        val r = min(cellW, cellH) * 0.32f
        val total = cols * rows
        val filled = displayPct?.let {
            (it.coerceIn(0f, 100f) / 100f * total).toInt()
        } ?: 0
        val nearFull = (displayPct ?: 0f) >= 90f
        for (i in 0 until total) {
            val c = i % cols
            val row = i / cols
            val x = cellW * (c + 0.5f)
            val y = cellH * (row + 0.5f)
            if (i < filled) {
                val head = i == filled - 1
                drawSphereDot(canvas, x, y, r * if (head) 1.2f else 1f,
                    when {
                        head -> p.sand
                        nearFull -> p.amber
                        else -> lerpColor(p.sage, p.sand, c.toFloat() / (cols - 1) * 0.7f)
                    }, 255, p)
            } else {
                dotPaint.style = Paint.Style.FILL
                dotPaint.color = withAlpha(p.steel, if (p.dark) 44 else 58)
                canvas.drawCircle(x, y, r * 0.62f, dotPaint)
            }
        }
    }
}

/**
 * Big metric number rendered in a real 5x7 dot matrix (digits, %,
 * ., -, /, :, n/a). Unknown glyphs render blank — callers only pass
 * numeric strings.
 */
class DotNumberView(
    ctx: Context,
    private val p: Palette,
    private val color: Int,
    dotDp: Float = 3.2f
) : View(ctx) {

    init { isClickable = false; isFocusable = false }

    private val pitch = dotDp * resources.displayMetrics.density
    var text: String = "n/a"
        set(value) {
            if (field == value) return
            field = value
            contentDescription = value
            requestLayout()
            invalidate()
            // Gentle settle when the measured value changes.
            if (isShown && motionScale(context) > 0f) {
                alpha = 0.55f
                scaleX = 0.97f; scaleY = 0.97f
                animate().alpha(1f).scaleX(1f).scaleY(1f)
                    .setDuration(320)
                    .setInterpolator(
                        android.view.animation.DecelerateInterpolator())
                    .start()
            }
        }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = (text.length * 6 * pitch).toInt().coerceAtLeast(1)
        val h = (7 * pitch).toInt().coerceAtLeast(1)
        // rc.8: honour the spec instead of always reporting the
        // intrinsic size (EXACTLY/AT_MOST parents get their say).
        setMeasuredDimension(
            SwitchMeasure.resolve(w,
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(h,
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val r = pitch * 0.36f
        text.forEachIndexed { ci, ch ->
            val glyph = GLYPHS[ch] ?: GLYPHS[' ']!!
            for (row in 0 until 7) {
                val bits = glyph[row]
                for (col in 0 until 5) {
                    if (bits and (1 shl (4 - col)) == 0) continue
                    val x = (ci * 6 + col + 0.5f) * pitch
                    val y = (row + 0.5f) * pitch
                    drawSphereDot(canvas, x, y, r, color, 255, p)
                }
            }
        }
    }

    companion object {
        private fun g(vararg rows: String): IntArray =
            rows.map { row ->
                var bits = 0
                row.forEachIndexed { i, ch -> if (ch == '#') bits = bits or (1 shl (4 - i)) }
                bits
            }.toIntArray()

        private val GLYPHS: Map<Char, IntArray> = mapOf(
            '0' to g(".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###."),
            '1' to g("..#..", ".##..", "..#..", "..#..", "..#..", "..#..", ".###."),
            '2' to g(".###.", "#...#", "....#", "...#.", "..#..", ".#...", "#####"),
            '3' to g("#####", "...#.", "..#..", "...#.", "....#", "#...#", ".###."),
            '4' to g("...#.", "..##.", ".#.#.", "#..#.", "#####", "...#.", "...#."),
            '5' to g("#####", "#....", "####.", "....#", "....#", "#...#", ".###."),
            '6' to g("..##.", ".#...", "#....", "####.", "#...#", "#...#", ".###."),
            '7' to g("#####", "....#", "...#.", "..#..", "..#..", "..#..", "..#.."),
            '8' to g(".###.", "#...#", "#...#", ".###.", "#...#", "#...#", ".###."),
            '9' to g(".###.", "#...#", "#...#", ".####", "....#", "...#.", ".##.."),
            '%' to g("##..#", "##.#.", "...#.", "..#..", ".#...", ".#.##", "#..##"),
            '.' to g(".....", ".....", ".....", ".....", ".....", ".##..", ".##.."),
            '-' to g(".....", ".....", ".....", ".###.", ".....", ".....", "....."),
            '/' to g("....#", "....#", "...#.", "..#..", ".#...", ".#...", "#...."),
            ':' to g(".....", ".##..", ".##..", ".....", ".##..", ".##..", "....."),
            'n' to g(".....", ".....", "#.##.", "##..#", "#...#", "#...#", "#...#"),
            'a' to g(".....", ".....", ".###.", "....#", ".####", "#...#", ".####"),
            ' ' to g(".....", ".....", ".....", ".....", ".....", ".....", ".....")
        )
    }
}
