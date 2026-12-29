package com.nodeva.app

import android.animation.ValueAnimator
import android.app.Activity
import android.app.Dialog
import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Typeface
import android.graphics.drawable.ColorDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.StateListDrawable
import android.os.Build
import android.provider.Settings
import android.text.Editable
import android.text.InputType
import android.text.TextWatcher
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.WindowManager
import android.view.animation.DecelerateInterpolator
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView

/**
 * NODEVA sheet/dialog design system (rc.3).
 *
 * Replaces every stock AlertDialog: Ariiq's phone screenshot showed
 * the grey 2015-era stock dialog colliding with the Holst system.
 * One floating bottom-sheet card for confirm / info / input / form /
 * choice, in both Holst themes, with pill actions, inset inputs,
 * inline validation, scrim, and a short rise/fade animation.
 * Destructive sheets are not dismissible by scrim tap or Back —
 * the explicit Cancel action is the way out.
 */

enum class SheetActionKind { PRIMARY, SECONDARY, DESTRUCTIVE, GHOST }

class SheetAction(
    val id: String,
    val label: String,
    val kind: SheetActionKind = SheetActionKind.SECONDARY,
    var enabled: Boolean = true,
    /** Return true to dismiss the sheet. */
    val onClick: () -> Boolean
)

class NodevaSheet internal constructor(
    private val dialog: Dialog,
    private val card: View,
    private val buttons: Map<String, Button>,
    private val animate: Boolean
) {
    private var closing = false

    fun setActionEnabled(id: String, enabled: Boolean) {
        buttons[id]?.let { b ->
            b.isEnabled = enabled
            b.alpha = if (enabled) 1f else 0.45f
        }
    }

    fun dismiss() {
        if (closing) return
        closing = true
        if (!animate) {
            dialog.dismiss()
            return
        }
        card.animate()
            .alpha(0f)
            .translationY(card.resources.displayMetrics.density * 20f)
            .setDuration(150)
            .withEndAction { dialog.dismiss() }
            .start()
    }
}

private fun Context.animationsEnabled(): Boolean = try {
    Settings.Global.getFloat(
        contentResolver, Settings.Global.ANIMATOR_DURATION_SCALE, 1f
    ) > 0f
} catch (e: Exception) {
    true
}

private fun Context.sheetButton(p: Palette, action: SheetAction): Button {
    val (fill, stroke, text) = when (action.kind) {
        SheetActionKind.PRIMARY -> Triple(p.greenDeep, p.greenDeep, p.onGreen)
        SheetActionKind.DESTRUCTIVE -> Triple(
            p.red, p.red, if (p.dark) p.onAccent else p.ink
        )
        SheetActionKind.SECONDARY -> Triple(p.inset, p.line, p.ink)
        SheetActionKind.GHOST -> Triple(Color.TRANSPARENT, Color.TRANSPARENT, p.dim)
    }
    return Button(this).apply {
        this.text = action.label
        isAllCaps = false
        textSize = 15.5f
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
        setTextColor(text)
        val normal = box(p, fill, stroke, radiusDp = 999)
        val pressedBg = box(
            p,
            when (action.kind) {
                SheetActionKind.PRIMARY -> p.green
                SheetActionKind.DESTRUCTIVE -> p.red
                SheetActionKind.SECONDARY -> p.pressed
                SheetActionKind.GHOST -> p.inset
            },
            stroke, radiusDp = 999
        )
        background = StateListDrawable().apply {
            addState(intArrayOf(android.R.attr.state_pressed), pressedBg)
            addState(intArrayOf(), normal)
        }
        stateListAnimator = null
        addPressFeedback()
        setPadding(dp(20), dp(14), dp(20), dp(14))
        minHeight = dp(52)
        isEnabled = action.enabled
        alpha = if (action.enabled) 1f else 0.45f
        contentDescription = action.label
    }
}

/**
 * Show a NODEVA bottom sheet. [content] is placed in a bounded
 * scroll area; [actions] render as one full-width lead action with
 * the remaining actions in a row beneath it.
 */
fun Activity.showNodevaSheet(
    p: Palette,
    title: String,
    subtitle: String? = null,
    content: View? = null,
    actions: List<SheetAction>,
    cancellable: Boolean = true,
    focusView: View? = null,
    onDismiss: (() -> Unit)? = null
): NodevaSheet {
    val animate = animationsEnabled()
    val dialog = Dialog(this)
    dialog.requestWindowFeature(android.view.Window.FEATURE_NO_TITLE)

    val card = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        background = box(p, p.raised, p.line, radiusDp = 28)
        elevation = dp(10).toFloat()
        setPadding(dp(22), dp(10), dp(22), dp(18))
        contentDescription = title
    }
    // Grab handle.
    card.addView(View(this).apply {
        background = box(p, p.line, p.line, radiusDp = 999)
        layoutParams = LinearLayout.LayoutParams(dp(44), dp(5)).apply {
            gravity = Gravity.CENTER_HORIZONTAL
            bottomMargin = dp(16)
        }
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    })
    card.addView(tv(p, title, 20f, p.ink, bold = true).apply {
        if (Build.VERSION.SDK_INT >= 28) isAccessibilityHeading = true
    })
    if (!subtitle.isNullOrBlank()) {
        card.addView(tv(p, subtitle, 14f, p.dim).apply {
            setPadding(0, dp(6), 0, 0)
        })
    }
    if (content != null) {
        val maxH = (resources.displayMetrics.heightPixels * 0.58f).toInt()
        val scroll = ScrollView(this).apply {
            isFillViewport = false
            overScrollMode = View.OVER_SCROLL_IF_CONTENT_SCROLLS
            addView(content)
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply { topMargin = dp(14) }
        }
        // Bound the scroll area so long forms never cover the whole
        // screen; the actions stay pinned below it.
        scroll.post {
            if (scroll.height > maxH) {
                scroll.layoutParams = LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT, maxH
                ).apply { topMargin = dp(14) }
            }
        }
        card.addView(scroll)
    }

    val buttons = mutableMapOf<String, Button>()
    lateinit var sheet: NodevaSheet
    val actionWrap = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(0, dp(18), 0, 0)
    }
    fun addAction(action: SheetAction, parent: LinearLayout, weight: Float) {
        val b = sheetButton(p, action)
        buttons[action.id] = b
        b.setOnClickListener { if (action.onClick()) sheet.dismiss() }
        parent.addView(b, LinearLayout.LayoutParams(
            if (weight > 0f) 0 else ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT, weight
        ).apply {
            if (weight > 0f && parent.childCount > 0) marginStart = dp(10)
            topMargin = dp(4)
        })
    }
    if (actions.isNotEmpty()) {
        // Lead action (primary/destructive, else first) full width;
        // the rest share a row beneath.
        val lead = actions.firstOrNull {
            it.kind == SheetActionKind.PRIMARY || it.kind == SheetActionKind.DESTRUCTIVE
        } ?: actions.first()
        addAction(lead, actionWrap, 0f)
        val rest = actions.filter { it !== lead }
        if (rest.isNotEmpty()) {
            val row = LinearLayout(this).apply { orientation = LinearLayout.HORIZONTAL }
            rest.forEach { addAction(it, row, 1f) }
            actionWrap.addView(row)
        }
    }
    card.addView(actionWrap)

    val root = FrameLayout(this).apply {
        setPadding(dp(12), dp(12), dp(12), dp(12))
        addView(card, FrameLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT,
            Gravity.BOTTOM
        ))
    }
    dialog.setContentView(root)
    dialog.setCancelable(cancellable)
    dialog.setCanceledOnTouchOutside(cancellable)
    dialog.setOnDismissListener { onDismiss?.invoke() }
    dialog.window?.apply {
        setBackgroundDrawable(ColorDrawable(Color.TRANSPARENT))
        setLayout(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        )
        setGravity(Gravity.BOTTOM)
        addFlags(WindowManager.LayoutParams.FLAG_DIM_BEHIND)
        setDimAmount(0.58f)
        setSoftInputMode(
            WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE or
                if (focusView != null) WindowManager.LayoutParams.SOFT_INPUT_STATE_ALWAYS_VISIBLE
                else WindowManager.LayoutParams.SOFT_INPUT_STATE_HIDDEN
        )
    }
    sheet = NodevaSheet(dialog, card, buttons, animate)
    dialog.show()
    if (animate) {
        card.alpha = 0f
        card.translationY = dp(28).toFloat()
        card.animate().alpha(1f).translationY(0f)
            .setDuration(230)
            .setInterpolator(DecelerateInterpolator())
            .start()
    }
    if (focusView != null) {
        focusView.post {
            focusView.requestFocus()
            val imm = getSystemService(Context.INPUT_METHOD_SERVICE) as? InputMethodManager
            imm?.showSoftInput(focusView, InputMethodManager.SHOW_IMPLICIT)
        }
    }
    return sheet
}

/** Confirmation sheet. Destructive confirmations cannot be
 *  dismissed by scrim tap / Back. */
fun Activity.confirmSheet(
    p: Palette,
    title: String,
    message: String,
    positiveLabel: String,
    destructive: Boolean = false,
    negativeLabel: String = "Cancel",
    onNegative: (() -> Unit)? = null,
    onPositive: () -> Unit
) {
    showNodevaSheet(
        p, title, message, content = null,
        actions = listOf(
            SheetAction(
                "positive", positiveLabel,
                if (destructive) SheetActionKind.DESTRUCTIVE else SheetActionKind.PRIMARY
            ) { onPositive(); true },
            SheetAction("negative", negativeLabel, SheetActionKind.GHOST) {
                onNegative?.invoke(); true
            }
        ),
        cancellable = !destructive,
        onDismiss = if (destructive) null else onNegative
    )
}

/** Informational sheet with one acknowledgement action. */
fun Activity.infoSheet(
    p: Palette,
    title: String,
    message: String,
    buttonLabel: String = "Got it",
    onClose: (() -> Unit)? = null
) {
    showNodevaSheet(
        p, title, message, content = null,
        actions = listOf(
            SheetAction("ok", buttonLabel, SheetActionKind.PRIMARY) {
                onClose?.invoke(); true
            }
        ),
        cancellable = true,
        onDismiss = onClose
    )
}

/** Single-choice sheet: custom radio rows, tap to pick + dismiss. */
fun Activity.choiceSheet(
    p: Palette,
    title: String,
    labels: List<String>,
    checkedIndex: Int,
    onPick: (Int) -> Unit
) {
    val list = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    lateinit var sheet: NodevaSheet
    labels.forEachIndexed { index, label ->
        val selected = index == checkedIndex
        val row = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            background = box(
                p, if (selected) p.sageTint else p.inset,
                if (selected) p.sage else p.line, radiusDp = 16
            )
            setPadding(dp(16), dp(14), dp(16), dp(14))
            minimumHeight = dp(52)
            isClickable = true
            isFocusable = true
            contentDescription = label + if (selected) ", selected" else ""
            layoutParams = LinearLayout.LayoutParams(
                ViewGroup.LayoutParams.MATCH_PARENT,
                ViewGroup.LayoutParams.WRAP_CONTENT
            ).apply { bottomMargin = dp(8) }
        }
        // Custom radio: ring with a sage core when selected.
        row.addView(View(this).apply {
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(if (selected) p.greenDeep else Color.TRANSPARENT)
                setStroke(dp(2), if (selected) p.greenDeep else p.dim)
            }
            layoutParams = LinearLayout.LayoutParams(dp(20), dp(20)).apply {
                marginEnd = dp(14)
            }
            importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
        })
        row.addView(tv(p, label, 15f, p.ink, bold = selected).apply {
            layoutParams = LinearLayout.LayoutParams(
                0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
            )
        })
        if (selected) {
            row.addView(tv(p, "✓", 16f, p.green, bold = true).apply {
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            })
        }
        row.setOnClickListener { onPick(index); sheet.dismiss() }
        list.addView(row)
    }
    sheet = showNodevaSheet(
        p, title, null, content = list,
        actions = listOf(
            SheetAction("cancel", "Cancel", SheetActionKind.GHOST) { true }
        ),
        cancellable = true
    )
}

/** A labelled inset input with helper text, inline error, and a
 *  show/hide toggle for password fields. */
class NodevaInput internal constructor(
    val view: LinearLayout,
    val edit: EditText,
    private val fieldRow: LinearLayout,
    private val errorView: TextView,
    private val helperView: TextView,
    private val p: Palette,
    private val ctx: Context
) {
    fun setError(message: String?) {
        if (message.isNullOrBlank()) {
            errorView.visibility = View.GONE
            helperView.visibility =
                if (helperView.text.isNullOrBlank()) View.GONE else View.VISIBLE
            fieldRow.background = ctx.box(p, p.inset, p.line, radiusDp = 16)
        } else {
            errorView.text = message
            errorView.visibility = View.VISIBLE
            helperView.visibility = View.GONE
            fieldRow.background = ctx.box(p, p.inset, p.red, radiusDp = 16)
            edit.contentDescription = "${edit.hint ?: "Input"}: $message"
        }
    }
}

fun Context.nodevaInput(
    p: Palette,
    label: String,
    hint: String = label,
    helper: String? = null,
    initial: String = "",
    password: Boolean = false,
    numeric: Boolean = false,
    mono: Boolean = false
): NodevaInput {
    val wrap = LinearLayout(this).apply {
        orientation = LinearLayout.VERTICAL
        setPadding(0, dp(6), 0, dp(2))
    }
    wrap.addView(tv(p, label, 13f, p.dim, bold = true, spacing = 0.04f).apply {
        setPadding(dp(4), 0, 0, dp(7))
    })
    val fieldRow = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        background = box(p, p.inset, p.line, radiusDp = 16)
        setPadding(dp(4), dp(2), dp(4), dp(2))
    }
    val edit = EditText(this).apply {
        this.hint = hint
        setText(initial)
        if (initial.isNotEmpty()) setSelection(initial.length)
        setTextColor(p.ink)
        setHintTextColor(p.dim)
        textSize = 16f
        typeface = if (mono) Typeface.MONOSPACE else Typeface.SANS_SERIF
        background = null
        setPadding(dp(14), dp(13), dp(8), dp(13))
        minHeight = dp(52)
        imeOptions = EditorInfo.IME_ACTION_DONE
        inputType = when {
            password -> InputType.TYPE_CLASS_TEXT or
                InputType.TYPE_TEXT_VARIATION_PASSWORD
            numeric -> InputType.TYPE_CLASS_NUMBER
            else -> InputType.TYPE_CLASS_TEXT
        }
        contentDescription = label
        layoutParams = LinearLayout.LayoutParams(
            0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
        )
    }
    fieldRow.addView(edit)
    if (password) {
        var visible = false
        val toggle = tv(p, "Show", 13f, p.green, bold = true).apply {
            gravity = Gravity.CENTER
            minWidth = dp(56)
            minHeight = dp(48)
            setPadding(dp(8), dp(12), dp(8), dp(12))
            contentDescription = "Show password"
            isClickable = true
            isFocusable = true
        }
        toggle.setOnClickListener {
            visible = !visible
            val pos = edit.selectionStart
            edit.inputType = InputType.TYPE_CLASS_TEXT or
                if (visible) InputType.TYPE_TEXT_VARIATION_VISIBLE_PASSWORD
                else InputType.TYPE_TEXT_VARIATION_PASSWORD
            edit.typeface = Typeface.SANS_SERIF
            if (pos >= 0) edit.setSelection(pos)
            toggle.text = if (visible) "Hide" else "Show"
            toggle.contentDescription =
                if (visible) "Hide password" else "Show password"
        }
        fieldRow.addView(toggle)
    }
    wrap.addView(fieldRow)
    val helperView = tv(p, helper ?: "", 12.5f, p.dim).apply {
        setPadding(dp(4), dp(7), dp(4), 0)
        visibility = if (helper.isNullOrBlank()) View.GONE else View.VISIBLE
    }
    val errorView = tv(p, "", 12.5f, p.red, bold = true).apply {
        setPadding(dp(4), dp(7), dp(4), 0)
        visibility = View.GONE
    }
    wrap.addView(helperView)
    wrap.addView(errorView)
    // Focus ring: sage stroke while editing (error stroke wins via
    // setError re-applying the background on the row's parent edit —
    // here we restyle the row itself).
    edit.setOnFocusChangeListener { _, hasFocus ->
        if (errorView.visibility != View.VISIBLE) {
            fieldRow.background = box(
                p, p.inset, if (hasFocus) p.sage else p.line, radiusDp = 16
            )
        }
    }
    return NodevaInput(wrap, edit, fieldRow, errorView, helperView, p, this)
}

/**
 * Single-field prompt sheet with inline validation. [validator]
 * returns an error message or null; the primary action stays
 * disabled until the value validates (when a validator is given).
 */
fun Activity.promptSheet(
    p: Palette,
    title: String,
    label: String,
    helper: String? = null,
    hint: String = label,
    initial: String = "",
    password: Boolean = false,
    positiveLabel: String = "Save",
    validator: ((String) -> String?)? = null,
    onOk: (String) -> Unit
) {
    val input = nodevaInput(
        p, label, hint = hint, helper = helper,
        initial = initial, password = password
    )
    lateinit var sheet: NodevaSheet
    fun validate(showError: Boolean): Boolean {
        val value = input.edit.text.toString().trim()
        val error = validator?.invoke(value)
        if (showError) input.setError(error)
        sheet.setActionEnabled("positive", error == null)
        return error == null
    }
    sheet = showNodevaSheet(
        p, title, null, content = input.view,
        actions = listOf(
            SheetAction("positive", positiveLabel, SheetActionKind.PRIMARY) {
                val value = input.edit.text.toString().trim()
                val error = validator?.invoke(value)
                if (error != null) {
                    input.setError(error)
                    false
                } else {
                    onOk(value)
                    true
                }
            },
            SheetAction("negative", "Cancel", SheetActionKind.GHOST) { true }
        ),
        cancellable = true,
        focusView = input.edit
    )
    if (validator != null) {
        validate(showError = false)
        input.edit.addTextChangedListener(object : TextWatcher {
            override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
            override fun afterTextChanged(s: Editable?) {
                // Only scold once the user has typed something.
                validate(showError = (s?.length ?: 0) > 0)
            }
        })
    }
    input.edit.setOnEditorActionListener { _, actionId, _ ->
        if (actionId == EditorInfo.IME_ACTION_DONE) {
            val value = input.edit.text.toString().trim()
            val error = validator?.invoke(value)
            if (error == null) {
                onOk(value)
                sheet.dismiss()
            } else {
                input.setError(error)
            }
            true
        } else false
    }
}

/** Custom checkbox row (replaces stock CheckBox). */
fun Context.nodevaCheckRow(
    p: Palette,
    label: String,
    checked: Boolean,
    onChange: (Boolean) -> Unit
): View {
    var state = checked
    val row = LinearLayout(this).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        background = box(p, p.inset, p.line, radiusDp = 16)
        setPadding(dp(14), dp(12), dp(14), dp(12))
        minimumHeight = dp(52)
        isClickable = true
        isFocusable = true
        contentDescription = label
        layoutParams = LinearLayout.LayoutParams(
            ViewGroup.LayoutParams.MATCH_PARENT,
            ViewGroup.LayoutParams.WRAP_CONTENT
        ).apply { topMargin = dp(10) }
    }
    val boxView = TextView(this).apply {
        gravity = Gravity.CENTER
        textSize = 14f
        typeface = Typeface.create("sans-serif-medium", Typeface.BOLD)
        layoutParams = LinearLayout.LayoutParams(dp(26), dp(26)).apply {
            marginEnd = dp(12)
        }
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    }
    fun render() {
        boxView.text = if (state) "✓" else ""
        boxView.setTextColor(p.onGreen)
        boxView.background = box(
            p, if (state) p.greenDeep else Color.TRANSPARENT,
            if (state) p.greenDeep else p.dim, radiusDp = 8
        )
        row.contentDescription = label + if (state) ", checked" else ", unchecked"
    }
    render()
    row.addView(boxView)
    row.addView(tv(p, label, 14f, p.ink).apply {
        layoutParams = LinearLayout.LayoutParams(
            0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
        )
    })
    row.setOnClickListener {
        state = !state
        render()
        onChange(state)
    }
    return row
}

/** Rounded custom progress bar (replaces stock ProgressBar).
 *  Indeterminate mode animates only while attached. */
class NodevaProgressView(context: Context, private val p: Palette) : View(context) {
    init { isClickable = false; isFocusable = false }

    var progress01: Float = 0f
        set(value) {
            field = value.coerceIn(0f, 1f)
            invalidate()
        }
    var indeterminate: Boolean = false
        set(value) {
            field = value
            if (value) startAnim() else stopAnim()
            invalidate()
        }

    private val trackPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = p.inset }
    private val fillPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = p.greenDeep }
    private var phase = 0f
    private var animator: ValueAnimator? = null

    private fun startAnim() {
        if (animator != null || !isAttachedToWindow) return
        animator = ValueAnimator.ofFloat(0f, 1f).apply {
            duration = 1100
            repeatCount = ValueAnimator.INFINITE
            addUpdateListener {
                phase = it.animatedValue as Float
                invalidate()
            }
            start()
        }
    }

    private fun stopAnim() {
        animator?.cancel()
        animator = null
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (indeterminate) startAnim()
    }

    override fun onDetachedFromWindow() {
        stopAnim()
        super.onDetachedFromWindow()
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        // rc.8: resolve against the spec (was: raw spec width,
        // fixed height ignoring an EXACTLY height param).
        setMeasuredDimension(
            SwitchMeasure.resolve(context.dp(160),
                MeasureSpec.getMode(widthMeasureSpec),
                MeasureSpec.getSize(widthMeasureSpec)),
            SwitchMeasure.resolve(
                (6 * resources.displayMetrics.density).toInt(),
                MeasureSpec.getMode(heightMeasureSpec),
                MeasureSpec.getSize(heightMeasureSpec)))
    }

    override fun onDraw(canvas: Canvas) {
        val r = height / 2f
        canvas.drawRoundRect(RectF(0f, 0f, width.toFloat(), height.toFloat()), r, r, trackPaint)
        if (indeterminate) {
            val seg = width * 0.32f
            val x = -seg + (width + seg) * phase
            canvas.save()
            canvas.clipRect(0f, 0f, width.toFloat(), height.toFloat())
            canvas.drawRoundRect(RectF(x, 0f, x + seg, height.toFloat()), r, r, fillPaint)
            canvas.restore()
        } else if (progress01 > 0f) {
            val w = (width * progress01).coerceAtLeast(height.toFloat())
            canvas.drawRoundRect(RectF(0f, 0f, w, height.toFloat()), r, r, fillPaint)
        }
    }
}

private const val SNACK_TAG = "nodeva-snackbar"

/** Custom pill snackbar (replaces stock Toast): raised Holst card
 *  floating above the bottom nav, sage status dot, auto-dismiss,
 *  replaces any snackbar already showing. */
fun Activity.showNodevaSnackbar(p: Palette, message: String) {
    val decor = window?.decorView as? ViewGroup ?: return
    decor.findViewWithTag<View>(SNACK_TAG)?.let { decor.removeView(it) }
    val bar = LinearLayout(this).apply {
        tag = SNACK_TAG
        // Decor overlay: never swallow touches meant for the UI
        // beneath it (rc.4 overlay audit).
        isClickable = false
        isFocusable = false
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        background = box(p, p.raised, p.line, radiusDp = 999)
        elevation = dp(8).toFloat()
        setPadding(dp(18), dp(13), dp(18), dp(13))
        contentDescription = message
    }
    bar.addView(View(this).apply {
        background = GradientDrawable().apply {
            shape = GradientDrawable.OVAL
            setColor(p.sage)
        }
        layoutParams = LinearLayout.LayoutParams(dp(9), dp(9)).apply {
            marginEnd = dp(12)
        }
        importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
    })
    bar.addView(tv(p, message, 14f, p.ink).apply {
        layoutParams = LinearLayout.LayoutParams(
            0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f
        )
    })
    val lp = FrameLayout.LayoutParams(
        ViewGroup.LayoutParams.MATCH_PARENT,
        ViewGroup.LayoutParams.WRAP_CONTENT,
        Gravity.BOTTOM
    ).apply {
        marginStart = dp(16); marginEnd = dp(16); bottomMargin = dp(104)
    }
    decor.addView(bar, lp)
    bar.announceForAccessibility(message)
    if (animationsEnabled()) {
        bar.alpha = 0f
        bar.translationY = dp(16).toFloat()
        bar.animate().alpha(1f).translationY(0f).setDuration(200).start()
    }
    bar.postDelayed({
        if (bar.parent == null) return@postDelayed
        if (animationsEnabled()) {
            bar.animate().alpha(0f).translationY(dp(10).toFloat())
                .setDuration(160)
                .withEndAction { (bar.parent as? ViewGroup)?.removeView(bar) }
                .start()
        } else {
            (bar.parent as? ViewGroup)?.removeView(bar)
        }
    }, 3400)
}
