package com.nodeva.app

import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.provider.Settings
import android.view.MotionEvent
import android.view.accessibility.AccessibilityNodeInfo
import android.view.animation.DecelerateInterpolator
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.view.Gravity
import android.view.View
import android.widget.Button
import android.widget.LinearLayout
import android.widget.TextView

/**
 * NODEVA design system — Holst soft layered surfaces (rc.2 redesign).
 * Reference palette (Ariiq): #0D1B2A #1B263B #415A77 #778D7A
 * #D4C4A8 #F4F1DE. Same tokens as web/styles/nodeva.css.
 *
 * Layers: bg (base) -> surface -> raised (cards) -> inset (inputs,
 * list wells, chart wells) -> pressed. Radius scale 4/8/12/16/20/24,
 * pill for primary actions, tabs and badges. No gradients/glass.
 *
 * Legacy field names (green/greenDeep/steel/amber/red/onGreen) are kept
 * because every screen references them; their values are now the
 * text-safe Holst derivatives:
 *  - green     = sage made readable as text/icon on the base
 *  - greenDeep = primary pill fill (raw sage in dark, darkened in light)
 *  - onGreen   = text on the primary fill
 * Contrast (WCAG, computed, see REDESIGN-NOTES.md): dark ink/bg 15.31,
 * ink/surface 13.33, dim/surface 8.73, green/surface 6.84,
 * onGreen/greenDeep 4.87; light ink/bg 15.31, dim/bg 6.26,
 * green/bg 6.06, onGreen/greenDeep 6.06. All AA for normal text.
 */
class Palette(val dark: Boolean) {
    // Base layers
    val bg = c(if (dark) "#0D1B2A" else "#F4F1DE")
    val surface = c(if (dark) "#1B263B" else "#FBF8EC")
    val raised = c(if (dark) "#22314A" else "#FFFDF4")
    val inset = c(if (dark) "#122336" else "#E9E2CC")
    val pressed = c(if (dark) "#2A3D5C" else "#E2D8BE")
    val line = c(if (dark) "#2E4059" else "#D8CBAE")

    // Ink
    val ink = c(if (dark) "#F4F1DE" else "#0D1B2A")
    val dim = c(if (dark) "#C9D6E6" else "#33475F")

    // Holst accents (raw reference values, for fills/marks)
    val steelBlue = c("#415A77")
    val sage = c("#778D7A")
    val sand = c("#D4C4A8")
    val sageTint = c(if (dark) "#2A3B33" else "#DCE5D8")
    val sandTint = c(if (dark) "#3A3428" else "#EFE3CB")

    // Text-safe derivatives (legacy names, used everywhere)
    val steel = c(if (dark) "#8FA8C4" else "#415A77")
    val green = c(if (dark) "#9DB4A2" else "#47604E")
    val greenDeep = c(if (dark) "#778D7A" else "#47604E")
    val onGreen = c(if (dark) "#0D1B2A" else "#F4F1DE")
    val amber = c(if (dark) "#E0B36A" else "#8A5A12")
    val red = c(if (dark) "#E88A7A" else "#9E3426")

    // rc.7: every colour in the app resolves through this palette.
    // A future palette swap is a one-file change; screens, nav,
    // dialogs and charts hold no hex literals of their own.
    val navBar = c(if (dark) "#16233A" else "#1B263B")
    val navInk = c("#F4F1DE")
    val navIdle = c("#C9D6E6")
    val folderShadow = c(if (dark) "#060D16" else "#0D1B2A")
    val folderStroke = c(if (dark) "#3D5878" else "#0D1B2A")
    /** Ink drawn on top of a service/tab accent fill. */
    val onAccent = c("#0D1B2A")
    val dotShadow = c(if (dark) "#000000" else "#0D1B2A")
    val dotHighlight = c("#F4F1DE")
    val redTint = c(if (dark) "#3A2A28" else "#F0DCD2")
    /** Folder/tab accents only (Ariiq's rule): tab + icon tile. */
    val serviceAccents: Map<String, Int> = mapOf(
        "file_server" to c("#778D7A"),
        "websites" to c("#D4C4A8"),
        "media" to c("#8FA8C4"),
        "api" to c("#9DB4A2"),
        "cloud" to c("#C9B48F"),
        "dashboard" to c("#5B7A99")
    )
    val tabAccents: List<Int> = listOf(
        c("#778D7A"), c("#D4C4A8"), c("#8FA8C4"),
        c("#9DB4A2"), c("#C9B48F"), c("#778D7A")
    )
    fun serviceAccent(id: String): Int = serviceAccents[id] ?: sage

    private fun c(hex: String): Int = Color.parseColor(hex)
}

fun Context.dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

/** Locked type scale (rc.7). Call sites may ask for any size; the
 *  rendered size snaps to the nearest step so hierarchy stays
 *  systematic across every screen. */
object TypeScale {
    val steps = floatArrayOf(10f, 11f, 12f, 13f, 15f, 17f, 20f, 24f, 28f)
    fun snap(size: Float): Float =
        steps.minByOrNull { kotlin.math.abs(it - size) } ?: size
}

/** Locked radius scale (rc.7): 8 / 12 / 16 / 20 / 28 / pill. */
object RadiusScale {
    val steps = intArrayOf(8, 12, 16, 20, 28)
    fun snap(radiusDp: Int): Int = when {
        radiusDp >= 999 -> 999
        else -> steps.minByOrNull { kotlin.math.abs(it - radiusDp) } ?: radiusDp
    }
}

/** Soft layered box. A fill of [Palette.surface] is treated as an
 *  inset well (inputs, badges, conflict sides all asked for surface),
 *  so existing call sites pick up the inset layer automatically. */
fun Context.box(
    p: Palette, fill: Int, stroke: Int = p.line, radiusDp: Int = 16
): GradientDrawable = GradientDrawable().apply {
    shape = GradientDrawable.RECTANGLE
    cornerRadius = dp(RadiusScale.snap(radiusDp)).toFloat()
    setColor(if (fill == p.surface) p.inset else fill)
    setStroke(dp(1).coerceAtLeast(1), stroke)
}

/** Raised card container: radius 20, thin border, soft elevation. */
fun Context.card(p: Palette): LinearLayout = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    background = box(p, p.raised, p.line, radiusDp = 20)
    setPadding(dp(16), dp(10), dp(16), dp(10))
    elevation = dp(2).toFloat()
    layoutParams = LinearLayout.LayoutParams(
        LinearLayout.LayoutParams.MATCH_PARENT,
        LinearLayout.LayoutParams.WRAP_CONTENT
    ).apply { bottomMargin = dp(12) }
}

/** Inset well container (chart wells, list wells). */
fun Context.insetWell(p: Palette): LinearLayout = LinearLayout(this).apply {
    orientation = LinearLayout.VERTICAL
    background = box(p, p.inset, p.line, radiusDp = 16)
    setPadding(dp(14), dp(12), dp(14), dp(12))
}

fun Context.tv(
    p: Palette, text: String, size: Float = 15f, color: Int = p.ink,
    bold: Boolean = false, mono: Boolean = false, spacing: Float = 0f
): TextView = TextView(this).apply {
    this.text = text
    textSize = TypeScale.snap(size)
    setTextColor(color)
    typeface = when {
        mono -> Typeface.MONOSPACE
        // H1 bold / H2 semibold feel without a bundled font file.
        bold -> Typeface.create("sans-serif-medium", Typeface.BOLD)
        else -> Typeface.SANS_SERIF
    }
    if (spacing > 0f) letterSpacing = spacing
    setLineSpacing(0f, 1.35f)
}

/** Section label: sage dot + eyebrow, alive but quiet. */
fun Context.sectionLabel(p: Palette, text: String): View {
    val row = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        setPadding(dp(2), dp(26), 0, dp(10))
    }
    row.addView(View(this).apply {
        background = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(p.sage)
        }
        layoutParams = LinearLayout.LayoutParams(dp(7), dp(7)).apply {
            marginEnd = dp(9)
        }
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    })
    row.addView(tv(p, text.uppercase(), 12f, p.green, bold = true, spacing = 0.16f))
    return row
}

fun Context.divider(p: Palette): View = View(this).apply {
    setBackgroundColor(Color.argb(90, Color.red(p.line), Color.green(p.line), Color.blue(p.line)))
    layoutParams = LinearLayout.LayoutParams(
        LinearLayout.LayoutParams.MATCH_PARENT, dp(1).coerceAtLeast(1)
    )
}

/** Pill primary (sage fill) / pill secondary (raised outline).
 *  Pressed state uses the pressed layer token. Touch target >= 48dp. */
fun Context.nodevaButton(p: Palette, text: String, primary: Boolean = false): Button =
    Button(this).apply {
        this.text = text
        isAllCaps = false
        textSize = 15f
        typeface = Typeface.create("sans-serif-medium", Typeface.NORMAL)
        setTextColor(if (primary) p.onGreen else p.ink)
        val normal = box(
            p, if (primary) p.greenDeep else p.raised,
            if (primary) p.greenDeep else p.line, radiusDp = 999
        )
        val pressedBg = box(
            p, if (primary) p.green else p.pressed,
            if (primary) p.green else p.steel, radiusDp = 999
        )
        background = StateListDrawable().apply {
            addState(intArrayOf(android.R.attr.state_pressed), pressedBg)
            addState(intArrayOf(), normal)
        }
        stateListAnimator = null
        addPressFeedback()
        setPadding(dp(20), dp(12), dp(20), dp(12))
        minHeight = dp(48)
        minWidth = dp(48)
        layoutParams = LinearLayout.LayoutParams(
            LinearLayout.LayoutParams.WRAP_CONTENT,
            LinearLayout.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(6); bottomMargin = dp(6); marginEnd = dp(8) }
    }

/**
 * Custom NODEVA switch (rc.7) — replaces the last stock widget.
 * Canvas track/thumb in the Holst family of the chips and sheets:
 * inset track, sage fill travelling with the thumb, soft shadow,
 * spring-free decelerate slide. Tap or drag; 64x48dp minimum touch
 * target; checkable accessibility node. Programmatic [isChecked]
 * changes animate but never fire the listener (callers that revert
 * a change, e.g. the public-website confirmation, stay in control);
 * only a user gesture fires it.
 */
class NodevaSwitch(
    context: Context,
    private val p: Palette
) : View(context) {

    private var checkedState = false
    private var thumbPos = 0f // 0 = off, 1 = on
    private var animator: ValueAnimator? = null
    private var listener: ((View, Boolean) -> Unit)? = null
    private var downX = 0f
    private var dragging = false

    var isChecked: Boolean
        get() = checkedState
        set(value) {
            if (checkedState == value && thumbPos == if (value) 1f else 0f) return
            checkedState = value
            animateThumb(if (value) 1f else 0f)
            sendAccessibilityEvent(
                android.view.accessibility.AccessibilityEvent.TYPE_VIEW_CLICKED)
        }

    fun setOnCheckedChangeListener(l: (View, Boolean) -> Unit) { listener = l }

    init {
        isClickable = true
        isFocusable = true
        minimumWidth = context.dp(64)
        minimumHeight = context.dp(48)
    }

    // rc.8: without this, View's default measure returns the full
    // AT_MOST spec size — the switch stretched across its whole
    // row, crushed the text column to ~0px, and the wrapped text
    // ballooned the card (Ariiq's rc.7 screenshot). Desired size
    // is fixed 64x48dp; EXACTLY params still win.
    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        setMeasuredDimension(
            SwitchMeasure.resolve(
                context.dp(64),
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(
                context.dp(48),
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    private fun motionOn(): Boolean = try {
        Settings.Global.getFloat(context.contentResolver,
            Settings.Global.ANIMATOR_DURATION_SCALE, 1f) > 0f
    } catch (e: Exception) { true }

    private fun animateThumb(target: Float) {
        animator?.cancel()
        if (!motionOn() || !isAttachedToWindow) {
            thumbPos = target
            invalidate()
            return
        }
        animator = ValueAnimator.ofFloat(thumbPos, target).apply {
            duration = 220
            interpolator = DecelerateInterpolator()
            addUpdateListener {
                thumbPos = it.animatedValue as Float
                invalidate()
            }
            start()
        }
    }

    private fun userToggle(to: Boolean) {
        if (!isEnabled) return
        checkedState = to
        animateThumb(if (to) 1f else 0f)
        listener?.invoke(this, to)
    }

    override fun performClick(): Boolean {
        super.performClick()
        userToggle(!checkedState)
        return true
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        if (!isEnabled) return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                downX = event.x
                dragging = false
                animator?.cancel()
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (kotlin.math.abs(event.x - downX) > context.dp(6)) {
                    dragging = true
                    parent?.requestDisallowInterceptTouchEvent(true)
                }
                if (dragging) {
                    val trackW = context.dp(52).toFloat()
                    val start = (width - trackW) / 2f
                    thumbPos = ((event.x - start) / trackW).coerceIn(0f, 1f)
                    invalidate()
                }
                return true
            }
            MotionEvent.ACTION_UP -> {
                parent?.requestDisallowInterceptTouchEvent(false)
                if (dragging) {
                    userToggle(thumbPos >= 0.5f)
                } else {
                    performClick()
                }
                dragging = false
                return true
            }
            MotionEvent.ACTION_CANCEL -> {
                parent?.requestDisallowInterceptTouchEvent(false)
                dragging = false
                animateThumb(if (checkedState) 1f else 0f)
                return true
            }
        }
        return super.onTouchEvent(event)
    }

    override fun onInitializeAccessibilityNodeInfo(info: AccessibilityNodeInfo) {
        super.onInitializeAccessibilityNodeInfo(info)
        info.className = "android.widget.Switch"
        info.isCheckable = true
        info.isChecked = checkedState
    }

    override fun onDetachedFromWindow() {
        animator?.cancel()
        super.onDetachedFromWindow()
    }

    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val d = resources.displayMetrics.density
        val trackW = 52f * d
        val trackH = 32f * d
        val left = (width - trackW) / 2f
        val top = (height - trackH) / 2f
        val alpha = if (isEnabled) 255 else 110
        // Track: inset -> sage as the thumb travels.
        paint.style = Paint.Style.FILL
        paint.color = lerpArgb(p.inset, p.greenDeep, thumbPos)
        paint.alpha = alpha
        canvas.drawRoundRect(left, top, left + trackW, top + trackH,
            trackH / 2f, trackH / 2f, paint)
        // Track hairline, stronger while off.
        paint.style = Paint.Style.STROKE
        paint.strokeWidth = 1f * d
        paint.color = lerpArgb(p.line, p.greenDeep, thumbPos)
        paint.alpha = alpha
        canvas.drawRoundRect(left, top, left + trackW, top + trackH,
            trackH / 2f, trackH / 2f, paint)
        // Thumb with a soft shadow, cream on both states.
        val thumbR = 13f * d
        val cx = left + trackH / 2f + thumbPos * (trackW - trackH)
        val cy = top + trackH / 2f
        paint.style = Paint.Style.FILL
        paint.color = p.dotShadow
        paint.alpha = (alpha * 0.35f).toInt()
        canvas.drawCircle(cx, cy + 1.5f * d, thumbR, paint)
        paint.color = if (thumbPos > 0.5f) p.onGreen else p.dim
        paint.alpha = alpha
        canvas.drawCircle(cx, cy, thumbR, paint)
        // State dot inside the thumb: sage when on, quiet when off.
        paint.color = lerpArgb(p.steel, p.sage, thumbPos)
        paint.alpha = alpha
        canvas.drawCircle(cx, cy, 4f * d, paint)
    }

    private fun lerpArgb(a: Int, b: Int, t: Float): Int {
        val tt = t.coerceIn(0f, 1f)
        return Color.argb(
            (Color.alpha(a) + (Color.alpha(b) - Color.alpha(a)) * tt).toInt(),
            (Color.red(a) + (Color.red(b) - Color.red(a)) * tt).toInt(),
            (Color.green(a) + (Color.green(b) - Color.green(a)) * tt).toInt(),
            (Color.blue(a) + (Color.blue(b) - Color.blue(a)) * tt).toInt()
        )
    }
}

/**
 * NODEVA brand mark (rc.10) — same geometry as the launcher icon
 * (drawable/ic_launcher_foreground.xml): an old phone turned into a
 * local node hub. Phone silhouette = the device; the node
 * constellation inside traces the N; the ringed centre node is the
 * server core; two satellite nodes outside are LAN devices it
 * serves. Drawn on a navy tile so it reads identically in both
 * themes. Decorative only: never clickable, never eats touches.
 */
class BrandMarkView(context: Context, private val p: Palette) : View(context) {
    private val paint = Paint(Paint.ANTI_ALIAS_FLAG)

    init {
        isClickable = false
        isFocusable = false
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val d = (40 * resources.displayMetrics.density).toInt()
        setMeasuredDimension(
            resolveSize(d, widthMeasureSpec),
            resolveSize(d, heightMeasureSpec)
        )
    }

    override fun onDraw(canvas: Canvas) {
        val w = width.toFloat()
        val h = height.toFloat()
        if (w <= 0f || h <= 0f) return
        val s = minOf(w, h) / 108f
        val ox = (w - 108f * s) / 2f
        val oy = (h - 108f * s) / 2f
        fun x(v: Float) = ox + v * s
        fun y(v: Float) = oy + v * s

        // Navy tile (launcher background), radius like the old mark.
        paint.style = Paint.Style.FILL
        paint.color = Color.parseColor("#0D1B2A")
        canvas.drawRoundRect(0f, 0f, w, h, 12f * s * 2.7f, 12f * s * 2.7f, paint)

        // Satellite links + nodes (LAN devices).
        paint.style = Paint.Style.STROKE
        paint.strokeCap = Paint.Cap.ROUND
        paint.color = p.steelBlue
        paint.strokeWidth = 2.6f * s
        canvas.drawLine(x(27f), y(30f), x(40f), y(41f), paint)
        canvas.drawLine(x(81f), y(78f), x(68f), y(67f), paint)
        paint.style = Paint.Style.FILL
        paint.color = p.sand
        canvas.drawCircle(x(25f), y(28f), 3.6f * s, paint)
        canvas.drawCircle(x(83f), y(80f), 3.6f * s, paint)

        // Phone body.
        paint.color = Color.parseColor("#1B263B")
        canvas.drawRoundRect(x(34f), y(22f), x(74f), y(86f), 10f * s, 10f * s, paint)
        paint.style = Paint.Style.STROKE
        paint.color = Color.parseColor("#F4F1DE")
        paint.strokeWidth = 4.6f * s
        canvas.drawRoundRect(x(34f), y(22f), x(74f), y(86f), 10f * s, 10f * s, paint)

        // Camera dot.
        paint.style = Paint.Style.FILL
        paint.color = p.steelBlue
        canvas.drawCircle(x(54f), y(29f), 1.9f * s, paint)

        // Node constellation tracing the N.
        paint.style = Paint.Style.STROKE
        paint.strokeJoin = Paint.Join.ROUND
        paint.color = p.sage
        paint.strokeWidth = 3.4f * s
        val path = android.graphics.Path().apply {
            moveTo(x(45f), y(68f)); lineTo(x(45f), y(42f))
            lineTo(x(63f), y(68f)); lineTo(x(63f), y(42f))
        }
        canvas.drawPath(path, paint)
        paint.style = Paint.Style.FILL
        paint.color = Color.parseColor("#F4F1DE")
        for ((nx, ny) in listOf(45f to 68f, 45f to 42f, 63f to 68f, 63f to 42f)) {
            canvas.drawCircle(x(nx), y(ny), 4f * s, paint)
        }

        // Server core: ringed centre node.
        paint.color = p.sage
        canvas.drawCircle(x(54f), y(55f), 4.2f * s, paint)
        paint.style = Paint.Style.STROKE
        paint.color = p.sand
        paint.strokeWidth = 1.6f * s
        canvas.drawCircle(x(54f), y(55f), 5f * s, paint)

        // Home / server-slot bar.
        paint.style = Paint.Style.FILL
        paint.color = p.sand
        canvas.drawRoundRect(x(47f), y(76f), x(61f), y(79.5f), 1.75f * s, 1.75f * s, paint)
    }
}
