package com.nodeva.app

import android.animation.ArgbEvaluator
import android.animation.ValueAnimator
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.Path
import android.graphics.PorterDuff
import android.graphics.PorterDuffColorFilter
import android.graphics.Typeface
import android.provider.Settings
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.view.animation.DecelerateInterpolator
import android.view.animation.Interpolator
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.TextView
import kotlin.math.abs
import kotlin.math.exp
import kotlin.math.sin

/**
 * NODEVA motion system (rc.3): organic bump bottom navigation,
 * press feedback, staggered entrances, screen transitions and a
 * skeleton loader. Canvas/ValueAnimator only — no animation
 * library, nothing runs while the app is in the background, and
 * every animation collapses to instant/fade when the system
 * animator duration scale is 0 (reduced motion).
 */

fun Context.motionEnabled(): Boolean = try {
    Settings.Global.getFloat(
        contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f
    ) > 0f
} catch (e: Exception) {
    true
}

/** Damped-spring-ish easing: fast travel, one soft overshoot. */
private val springEase = Interpolator { t ->
    if (t >= 1f) 1f
    else (1.0 - exp(-5.2 * t) * kotlin.math.cos(7.5 * t)).toFloat()
        .coerceIn(0f, 1.06f)
}

/** Press feedback: gentle scale-down while touched. Click handling
 *  is untouched (returns false so the click still fires).
 *  rc.8: softened per Ariiq — rc.7 snapped down in 90 ms and
 *  sprang back with a hard overshoot, which read stiff/fast.
 *  Now the press eases in over 170 ms to a shallower scale and
 *  releases over 340 ms on the damped spring (one soft settle,
 *  no snap). */
fun View.addPressFeedback() {
    setOnTouchListener { v, event ->
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN ->
                if (v.context.motionEnabled()) {
                    v.animate().cancel()
                    v.animate().scaleX(0.978f).scaleY(0.978f)
                        .setDuration(170)
                        .setInterpolator(DecelerateInterpolator())
                        .start()
                }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL ->
                if (v.context.motionEnabled()) {
                    v.animate().cancel()
                    v.animate().scaleX(1f).scaleY(1f)
                        .setDuration(340)
                        .setInterpolator(springEase)
                        .start()
                } else {
                    v.scaleX = 1f; v.scaleY = 1f
                }
        }
        false
    }
}

/** Folder-card press: card slides into its hard shadow.
 *  rc.8: same softening — 160 ms ease-in, 320 ms damped-spring
 *  release instead of the rc.7 80/180 ms snap. */
fun View.addShadowPressFeedback(offsetDp: Int = 3) {
    setOnTouchListener { v, event ->
        if (v.context.motionEnabled()) {
            when (event.actionMasked) {
                MotionEvent.ACTION_DOWN -> {
                    v.animate().cancel()
                    v.animate()
                        .translationX(v.context.dp(offsetDp).toFloat())
                        .translationY(v.context.dp(offsetDp).toFloat())
                        .setDuration(160)
                        .setInterpolator(DecelerateInterpolator())
                        .start()
                }
                MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                    v.animate().cancel()
                    v.animate().translationX(0f).translationY(0f)
                        .setDuration(320)
                        .setInterpolator(springEase)
                        .start()
                }
            }
        }
        false
    }
}

/** Screen entrance: fade + rise + a whisper of scale, sliding in
 *  from the direction of travel (rc.7 direction-aware navigation):
 *  moving right in the tab order enters from the right, back/left
 *  from the left, same-tab refresh rises only. */
fun View.animateScreenIn(direction: Int = 0) {
    if (!context.motionEnabled()) return
    alpha = 0f
    translationY = context.dp(14).toFloat()
    translationX = context.dp(26 * direction.coerceIn(-1, 1)).toFloat()
    scaleX = 0.992f
    scaleY = 0.992f
    animate().alpha(1f).translationY(0f).translationX(0f)
        .scaleX(1f).scaleY(1f)
        .setDuration(300)
        .setInterpolator(DecelerateInterpolator())
        .start()
}

/** Staggered card/list entrance for the first children of a page.
 *  Bounded (max 10 items, 26 ms apart) so it never feels slow. */
fun ViewGroup.animateChildrenIn() {
    if (!context.motionEnabled()) return
    val count = minOf(childCount, 10)
    for (i in 0 until count) {
        val child = getChildAt(i)
        // rc.9: the service hero's alpha is owned by the folder
        // morph crossfade; staggering it too made them fight.
        if ((child.tag as? String)?.startsWith("serviceHero") == true) continue
        child.alpha = 0f
        child.translationY = context.dp(14).toFloat()
        child.animate().alpha(1f).translationY(0f)
            .setStartDelay(i * 26L)
            .setDuration(300)
            .setInterpolator(DecelerateInterpolator())
            .start()
    }
}

/** Skeleton loading block: soft pulsing inset rows, custom drawn
 *  by alpha animation on plain views (no stock spinner). */
fun Context.skeletonRows(p: Palette, rows: Int = 3): View {
    val wrap = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        contentDescription = "Loading"
    }
    repeat(rows) { i ->
        val row = View(this).apply {
            background = box(p, p.inset, p.line, radiusDp = 18)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT, dp(56)
            ).apply { bottomMargin = dp(8) }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        }
        wrap.addView(row)
        if (motionEnabled()) {
            row.alpha = 0.45f
            row.animate().alpha(1f)
                .setDuration(650)
                .setStartDelay(i * 120L)
                .withEndAction {
                    if (row.isAttachedToWindow) {
                        row.animate().alpha(0.45f).setDuration(650)
                            .withEndAction {
                                if (row.isAttachedToWindow) {
                                    row.animate().alpha(1f).setDuration(650).start()
                                }
                            }.start()
                    }
                }.start()
        }
    }
    return wrap
}

data class NavTab(val id: String, val label: String, val iconRes: Int)

/**
 * Organic bump bottom navigation (Ariiq's reference): a dark bar
 * whose top edge rises into a smooth hill that glides to the active
 * tab; the active icon rides in a coloured circle lifted above the
 * bar, the rest are quiet outline icons. Adapted to Holst: navy /
 * cream bar, sage-sand-steel circle variations instead of neon.
 * Six tabs, label only under the active circle, 48dp+ targets via
 * transparent overlay buttons (real accessibility nodes).
 */
class BumpNavView(
    context: Context,
    private val p: Palette,
    private val tabs: List<NavTab>,
    initialIndex: Int,
    private val onSelect: (Int) -> Unit
) : FrameLayout(context) {

    private val density = resources.displayMetrics.density
    private fun d(v: Float): Float = v * density

    private var activeIndex = initialIndex.coerceIn(0, tabs.size - 1)
    private var centerFraction = (activeIndex + 0.5f) / tabs.size
    private var circleColor = circleColorFor(activeIndex)
    private var animator: ValueAnimator? = null
    private var labelAlpha = 1f

    private val barPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = p.navBar
        style = Paint.Style.FILL
    }
    private val circlePaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        style = Paint.Style.FILL
    }
    private val labelPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = p.navInk
        textAlign = Paint.Align.CENTER
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
        textSize = d(10f)
    }

    private fun circleColorFor(index: Int): Int =
        p.tabAccents[index % p.tabAccents.size]

    private val targets: LinearLayout

    init {
        setWillNotDraw(false)
        // Transparent touch/accessibility targets over each tab cell.
        targets = LinearLayout(context).apply {
            orientation = LinearLayout.HORIZONTAL
        }
        tabs.forEachIndexed { index, tab ->
            targets.addView(TextView(context).apply {
                contentDescription = tab.label + " tab" +
                    if (index == activeIndex) ", selected" else ""
                isClickable = true
                isFocusable = true
                minHeight = context.dp(48)
                setOnClickListener { onSelect(index) }
                layoutParams = LinearLayout.LayoutParams(
                    0, ViewGroup.LayoutParams.MATCH_PARENT, 1f
                )
            })
        }
        addView(targets, LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.MATCH_PARENT
        ))
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val w = MeasureSpec.getSize(widthMeasureSpec)
        val h = d(88f).toInt()
        // rc.3 BUG (Ariiq's phone: bottom nav unpressable): this
        // override set our own size but never measured the child
        // touch targets, so FrameLayout laid them out at 0x0 and
        // no tab could ever receive a touch. Measure the targets
        // at exactly the bar size so each tab cell is real.
        targets.measure(
            MeasureSpec.makeMeasureSpec(w, MeasureSpec.EXACTLY),
            MeasureSpec.makeMeasureSpec(h, MeasureSpec.EXACTLY)
        )
        setMeasuredDimension(w, h)
    }

    override fun onLayout(
        changed: Boolean, left: Int, top: Int, right: Int, bottom: Int
    ) {
        // Belt and braces: pin the targets to the full bar bounds
        // explicitly instead of trusting measured child sizes.
        targets.layout(0, 0, right - left, bottom - top)
    }

    /**
     * Fallback hit-test: only reached when no child target consumed
     * the touch (children get first chance in dispatch), so a tap
     * can never fire onSelect twice. Guarantees every point inside
     * the bar selects its tab even if a target somehow misses.
     */
    override fun onTouchEvent(event: MotionEvent): Boolean {
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> return true
            MotionEvent.ACTION_UP -> {
                val index = NavHitTest.tabIndexAt(
                    event.x, width.toFloat(), tabs.size
                )
                if (index >= 0) {
                    performClick()
                    onSelect(index)
                }
                return true
            }
            MotionEvent.ACTION_CANCEL -> return true
        }
        return super.onTouchEvent(event)
    }

    override fun performClick(): Boolean {
        super.performClick()
        return true
    }

    /** Glide the bump + circle to [index] with spring easing. */
    fun setActive(index: Int, animate: Boolean = true) {
        val target = index.coerceIn(0, tabs.size - 1)
        if (target == activeIndex && animator == null) {
            invalidate()
            return
        }
        val fromFraction = centerFraction
        val toFraction = (target + 0.5f) / tabs.size
        val fromColor = circleColor
        val toColor = circleColorFor(target)
        activeIndex = target
        // Refresh accessibility descriptions.
        val targets = getChildAt(0) as? LinearLayout
        tabs.forEachIndexed { i, tab ->
            targets?.getChildAt(i)?.contentDescription =
                tab.label + " tab" + if (i == target) ", selected" else ""
        }
        animator?.cancel()
        if (!animate || !context.motionEnabled() || width == 0) {
            centerFraction = toFraction
            circleColor = toColor
            labelAlpha = 1f
            invalidate()
            return
        }
        val distance = abs(toFraction - fromFraction)
        animator = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = (340 + distance * 420).toLong().coerceIn(340, 560)
            interpolator = springEase
            addUpdateListener { anim ->
                val t = anim.animatedValue as Float
                centerFraction = fromFraction + (toFraction - fromFraction) * t
                circleColor = ArgbEvaluator().evaluate(
                    t.coerceIn(0f, 1f), fromColor, toColor
                ) as Int
                // Label fades out mid-glide, back in on arrival.
                labelAlpha = abs(t * 2f - 1f).coerceIn(0f, 1f)
                invalidate()
            }
            addListener(object : android.animation.AnimatorListenerAdapter() {
                override fun onAnimationEnd(animation: android.animation.Animator) {
                    centerFraction = toFraction
                    circleColor = toColor
                    labelAlpha = 1f
                    animator = null
                    invalidate()
                }
            })
            start()
        }
    }

    override fun onDetachedFromWindow() {
        animator?.cancel()
        animator = null
        super.onDetachedFromWindow()
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        val w = width.toFloat()
        val barTop = d(34f)
        val barBottom = height.toFloat()
        val cx = w * centerFraction
        val hillHalf = d(58f)
        val hillTop = d(6f)
        val radius = d(24f)

        // Bar with organic bump: flat top, cubic hill around cx,
        // rounded bottom corners.
        val path = Path().apply {
            moveTo(0f, barTop + radius)
            quadTo(0f, barTop, radius, barTop)
            lineTo(cx - hillHalf, barTop)
            cubicTo(
                cx - hillHalf * 0.45f, barTop,
                cx - d(30f), hillTop,
                cx, hillTop
            )
            cubicTo(
                cx + d(30f), hillTop,
                cx + hillHalf * 0.45f, barTop,
                cx + hillHalf, barTop
            )
            lineTo(w - radius, barTop)
            quadTo(w, barTop, w, barTop + radius)
            lineTo(w, barBottom - radius)
            quadTo(w, barBottom, w - radius, barBottom)
            lineTo(radius, barBottom)
            quadTo(0f, barBottom, 0f, barBottom - radius)
            close()
        }
        canvas.drawPath(path, barPaint)

        val cellW = w / tabs.size
        val iconSize = d(23f).toInt()
        tabs.forEachIndexed { index, tab ->
            val tabCx = cellW * (index + 0.5f)
            val isActive = index == activeIndex
            val drawable = context.getDrawable(tab.iconRes) ?: return@forEachIndexed
            if (isActive) {
                // Lifted coloured circle + dark icon + label beneath.
                circlePaint.color = circleColor
                val cy = d(34f)
                canvas.drawCircle(cx, cy, d(25f), circlePaint)
                drawable.colorFilter = PorterDuffColorFilter(
                    p.onAccent, PorterDuff.Mode.SRC_IN
                )
                drawable.setBounds(
                    (cx - iconSize / 2).toInt(), (cy - iconSize / 2).toInt(),
                    (cx + iconSize / 2).toInt(), (cy + iconSize / 2).toInt()
                )
                drawable.draw(canvas)
                labelPaint.alpha = (labelAlpha * 255).toInt()
                canvas.drawText(tab.label, cx, barBottom - d(9f), labelPaint)
            } else {
                // Quiet outline icon; fades/scales down near the bump.
                val dist = abs(tabCx - cx)
                val near = (1f - (dist / (cellW * 1.6f)).coerceIn(0f, 1f))
                val scale = 1f - near * 0.12f
                val size = (iconSize * scale).toInt()
                val cy = barTop + d(24f)
                drawable.colorFilter = PorterDuffColorFilter(
                    p.navIdle, PorterDuff.Mode.SRC_IN
                )
                drawable.alpha = (235 - near * 70).toInt()
                drawable.setBounds(
                    (tabCx - size / 2).toInt(), (cy - size / 2).toInt(),
                    (tabCx + size / 2).toInt(), (cy + size / 2).toInt()
                )
                drawable.draw(canvas)
                drawable.alpha = 255
            }
        }
        // Keep the label from colliding with the circle on short bars:
        // it sits in the bar's lower band, circle bottom is at 59dp,
        // label baseline at height-9dp (79dp) — clear by design.
        @Suppress("UNUSED_EXPRESSION") sin(0.0)
    }
}

/** Gentle infinite pulse for a live status dot/chip. Stops itself
 *  when the view detaches or its window is no longer visible
 *  (background), so nothing animates off-screen; [restartPulses]
 *  re-arms tagged views when the activity resumes. Reduced motion
 *  (animator scale 0) leaves the view static. */
fun View.startPulse(minAlpha: Float = 0.45f, periodMs: Long = 1100) {
    setTag(PULSE_TAG, true)
    if (!context.motionEnabled()) return
    animate().cancel()
    alpha = 1f
    fun cycle() {
        if (!isAttachedToWindow || windowVisibility != View.VISIBLE) return
        animate().alpha(minAlpha).setDuration(periodMs / 2)
            .withEndAction {
                if (!isAttachedToWindow || windowVisibility != View.VISIBLE) {
                    alpha = 1f
                    return@withEndAction
                }
                animate().alpha(1f).setDuration(periodMs / 2)
                    .withEndAction { cycle() }.start()
            }.start()
    }
    if (isAttachedToWindow) cycle()
    else addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
        override fun onViewAttachedToWindow(v: View) {
            v.removeOnAttachStateChangeListener(this)
            cycle()
        }
        override fun onViewDetachedFromWindow(v: View) {}
    })
}

/** Re-arm every pulse-tagged view in the tree (activity onResume). */
fun View.restartPulses() {
    if (getTag(PULSE_TAG) == true) startPulse()
    if (this is ViewGroup) {
        for (i in 0 until childCount) getChildAt(i).restartPulses()
    }
}

private const val PULSE_TAG = 0x4E445056 // "NDVP"

/** Slow bob for empty-state icons: +-4dp, stops off-window. */
fun View.startBob() {
    if (!context.motionEnabled()) return
    fun cycle(up: Boolean) {
        if (!isAttachedToWindow || windowVisibility != View.VISIBLE) {
            translationY = 0f
            return
        }
        animate().translationY(if (up) -context.dp(4).toFloat() else 0f)
            .setDuration(1400)
            .setInterpolator(android.view.animation.AccelerateDecelerateInterpolator())
            .withEndAction { cycle(!up) }.start()
    }
    if (isAttachedToWindow) cycle(true)
    else addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
        override fun onViewAttachedToWindow(v: View) {
            v.removeOnAttachStateChangeListener(this)
            cycle(true)
        }
        override fun onViewDetachedFromWindow(v: View) {}
    })
}

/** Count a numeric metric value up from 0 (600 ms, decelerate).
 *  Non-numeric or reduced-motion values are set instantly. */
fun TextView.countUpTo(target: Double, format: (Double) -> String) {
    if (!context.motionEnabled() || target <= 0.0) {
        text = format(target)
        return
    }
    val anim = ValueAnimator.ofFloat(0f, 1f).apply {
        duration = 650
        interpolator = DecelerateInterpolator()
        addUpdateListener {
            text = format(target * (it.animatedValue as Float))
        }
    }
    addOnAttachStateChangeListener(object : View.OnAttachStateChangeListener {
        override fun onViewAttachedToWindow(v: View) {
            v.removeOnAttachStateChangeListener(this)
            anim.start()
        }
        override fun onViewDetachedFromWindow(v: View) { anim.cancel() }
    })
    if (isAttachedToWindow) anim.start()
}
