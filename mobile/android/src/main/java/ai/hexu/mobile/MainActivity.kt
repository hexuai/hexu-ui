package ai.hexu.mobile

import android.Manifest
import android.app.Activity
import android.content.Intent
import android.content.pm.PackageManager
import android.content.res.ColorStateList
import android.graphics.Color
import android.graphics.ImageDecoder
import android.graphics.Typeface
import android.graphics.drawable.BitmapDrawable
import android.graphics.drawable.GradientDrawable
import android.graphics.drawable.RippleDrawable
import android.graphics.drawable.StateListDrawable
import androidx.core.widget.doAfterTextChanged
import com.google.zxing.BinaryBitmap
import com.google.zxing.RGBLuminanceSource
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader
import android.os.Build
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.WindowInsets
import android.widget.*
import android.window.OnBackInvokedDispatcher
import com.journeyapps.barcodescanner.ScanIntentResult
import com.journeyapps.barcodescanner.ScanOptions
import org.json.JSONObject

class MainActivity : Activity() {
    companion object {
        private const val SCAN_REQUEST = 2
        private const val PHOTO_REQUEST = 3
        init { System.loadLibrary("hexu_ui_mobile") }
    }
    private external fun exchange(action: String, arg: String = "", extra: String = ""): String?

    private val accent = Color.rgb(123, 219, 205)
    private val muted = Color.rgb(170, 179, 192)
    private val root by lazy { column() }
    private val prefs by lazy { getPreferences(MODE_PRIVATE) }
    private var snapshot = JSONObject()
    private var selected = ""
    private val drafts = mutableMapOf<String, String>()
    private var sending = ""
    private var query = ""
    private var afterPermission: (() -> Unit)? = null
    private var endpointInput: EditText? = null
    private lateinit var addressError: TextView
    private var lastEndpoint: String? = null
    private lateinit var list: ListView
    private lateinit var composer: EditText
    private lateinit var send: Button
    private lateinit var notice: TextView
    private var previousLines = ""

    private fun dp(value: Int) = (value * resources.displayMetrics.density).toInt()
    private fun column() = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
    private fun row() = LinearLayout(this).apply { gravity = Gravity.CENTER_VERTICAL }
    private fun LinearLayout.fill(view: View) {
        val vertical = orientation == LinearLayout.VERTICAL
        addView(view, LinearLayout.LayoutParams(if (vertical) -1 else 0, if (vertical) 0 else -2, 1f))
    }
    private fun label(value: String, size: Float = 16f, color: Int = Color.WHITE) =
        TextView(this).apply {
            text = value
            textSize = size
            setTextColor(color)
            setPadding(0, dp(6), 0, dp(6))
        }
    private fun button(title: String, click: () -> Unit) = Button(this).apply {
        text = title
        isAllCaps = false
        setTextColor(accent)
        setOnClickListener { click() }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        root.setBackgroundColor(navy)
        root.setOnApplyWindowInsetsListener { _, insets ->
            val side = if (endpointInput == null) dp(18) else 0
            val top = if (endpointInput == null) dp(12) else 0
            if (Build.VERSION.SDK_INT >= 30) {
                val edges = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.ime() or WindowInsets.Type.displayCutout())
                root.setPadding(edges.left + side, edges.top + top, edges.right + side, edges.bottom + dp(10))
            } else root.setPadding(side, top, side, dp(10))
            insets
        }
        if (Build.VERSION.SDK_INT >= 33) {
            onBackInvokedDispatcher.registerOnBackInvokedCallback(OnBackInvokedDispatcher.PRIORITY_DEFAULT) { back() }
        }
        setContentView(root)
        login()
    }

    @Deprecated("For Android 12 and earlier")
    override fun onBackPressed() = back()

    private fun back() {
        if (selected.isEmpty()) finish()
        else {
            drafts[selected] = composer.text.toString()
            exchange("open")
            directory()
        }
    }

    private val poll = object : Runnable {
        override fun run() {
            exchange("poll")?.let { update(JSONObject(it)) }
            root.postDelayed(this, 150)
        }
    }

    override fun onStart() { super.onStart(); root.post(poll) }
    override fun onStop() { root.removeCallbacks(poll); super.onStop() }
    override fun onDestroy() { exchange("disconnect"); super.onDestroy() }

    private val navy = Color.rgb(13, 20, 40)
    private val peach = Color.rgb(255, 186, 122)
    private val caption = Color.rgb(184, 194, 222)

    private fun surface(color: Int, border: Int? = null) = GradientDrawable().apply {
        setColor(color)
        cornerRadius = dp(14).toFloat()
        if (border != null) setStroke(dp(1), border)
    }

    private fun EditText.styleInput(icon: Int) {
        setTextColor(Color.WHITE)
        setHintTextColor(caption)
        setSingleLine()
        setCompoundDrawablesRelativeWithIntrinsicBounds(icon, 0, 0, 0)
        compoundDrawablePadding = dp(12)
        minHeight = dp(54)
        textSize = 16f
        background = StateListDrawable().apply {
            addState(intArrayOf(android.R.attr.state_focused), surface(0xff192035.toInt(), peach))
            addState(intArrayOf(), surface(0xff192035.toInt(), 0xff475067.toInt()))
        }
        setPadding(dp(16), dp(10), dp(16), dp(10))
    }

    private fun pairAction(title: String, icon: Int, primary: Boolean = false, click: () -> Unit) =
        button(title, click).apply {
            textSize = 16f
            setTextColor(if (primary) navy else Color.WHITE)
            setTypeface(typeface, Typeface.BOLD)
            setCompoundDrawablesRelativeWithIntrinsicBounds(icon, 0, 0, 0)
            compoundDrawablePadding = dp(8)
            minWidth = 0
            minHeight = dp(54)
            setPadding(dp(16), dp(10), dp(16), dp(10))
            val base = surface(if (primary) peach else 0xff232a3d.toInt())
            background = RippleDrawable(ColorStateList.valueOf(0x40ffffff), base, null)
        }

    private fun LinearLayout.space(height: Int) = addView(Space(this@MainActivity), -1, dp(height))

    private fun login(error: String = "") {
        root.removeAllViews()
        selected = ""
        sending = ""
        snapshot = JSONObject()
        val url = EditText(this).apply {
            hint = "wss://host/ws"
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_URI
            imeOptions = EditorInfo.IME_FLAG_NO_PERSONALIZED_LEARNING or EditorInfo.IME_ACTION_NEXT
            importantForAutofill = View.IMPORTANT_FOR_AUTOFILL_NO
            setText(lastEndpoint ?: prefs.getString("endpoint", ""))
            id = View.generateViewId()
            styleInput(R.drawable.address)
        }
        endpointInput = url
        addressError = label("", 15f, Color.rgb(255, 166, 158)).apply {
            visibility = View.GONE
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        root.requestApplyInsets()
        val password = EditText(this).apply {
            hint = "Enter password"
            id = View.generateViewId()
            styleInput(R.drawable.password)
            inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_VARIATION_PASSWORD
            imeOptions = EditorInfo.IME_ACTION_GO
            typeface = Typeface.DEFAULT
        }
        val warning = label("Unencrypted connection. Use wss:// outside a trusted network.", 14f, caption)
        val failure = label(error, 16f, Color.rgb(255, 166, 158)).apply {
            visibility = if (error.isEmpty()) View.GONE else View.VISIBLE
            accessibilityLiveRegion = View.ACCESSIBILITY_LIVE_REGION_POLITE
        }
        val submit = pairAction("Connect", 0, primary = true) {
            val endpoint = url.text.toString().trim()
            val details = exchange("connection_info", endpoint)
            if (details == null) {
                showAddressError("Enter a WebSocket URL or a valid Paseo pairing link")
                return@pairAction
            }
            val info = JSONObject(details)
            val connect = {
                if (endpoint != lastEndpoint) drafts.clear()
                lastEndpoint = endpoint
                if (info.getBoolean("remember")) prefs.edit().putString("endpoint", endpoint).apply()
                exchange("connect", endpoint, password.text.toString())
                loginPending()
            }
            if (Build.VERSION.SDK_INT >= 37 && isLocal(info.getString("host")) &&
                checkSelfPermission(Manifest.permission.ACCESS_LOCAL_NETWORK) != PackageManager.PERMISSION_GRANTED) {
                afterPermission = connect
                requestPermissions(arrayOf(Manifest.permission.ACCESS_LOCAL_NETWORK), 1)
            } else connect()
        }
        fun validate() {
            val input = url.text.toString().trim()
            warning.visibility = if (input.startsWith("ws://", true)) View.VISIBLE else View.GONE
            submit.isEnabled = input.isNotEmpty()
            submit.alpha = if (submit.isEnabled) 1f else 0.55f
        }
        validate()
        url.doAfterTextChanged {
            addressError.visibility = View.GONE
            failure.visibility = View.GONE
            validate()
        }
        password.doAfterTextChanged { failure.visibility = View.GONE }
        password.setOnEditorActionListener { _, action, _ ->
            action == EditorInfo.IME_ACTION_GO && submit.isEnabled && submit.performClick()
        }

        val camera = packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
        val form = column().apply {
            setPadding(dp(24), dp(12), dp(24), dp(18))
            addView(label("Connect to Paseo", 33f).apply {
                setTypeface(typeface, Typeface.BOLD)
                letterSpacing = -0.025f
                isAccessibilityHeading = true
            })
            space(14)
            addView(row().apply {
                if (camera) {
                    fill(pairAction("Scan QR code", R.drawable.qr) { scan() })
                    addView(Space(this@MainActivity), dp(12), 1)
                }
                val photo = pairAction(if (camera) "" else "Choose QR image", R.drawable.photo) {
                    startActivityForResult(Intent(Intent.ACTION_OPEN_DOCUMENT).apply {
                        type = "image/*"
                        addCategory(Intent.CATEGORY_OPENABLE)
                    }, PHOTO_REQUEST)
                }
                photo.contentDescription = "Choose QR image"
                if (camera) addView(photo, dp(54), dp(54)) else fill(photo)
            })
            space(14)
            addView(row().apply {
                fun rule() = addView(View(this@MainActivity).apply { setBackgroundColor(0xff39405b.toInt()) },
                    LinearLayout.LayoutParams(0, dp(1), 1f))
                rule()
                addView(label("or enter manually", 14f, caption).apply {
                    setPadding(dp(14), dp(6), dp(14), dp(6))
                })
                rule()
            })
            space(12)
            addView(label("Daemon URL or pairing link", 15f, caption).apply { labelFor = url.id })
            addView(url)
            addView(addressError)
            space(12)
            addView(label("Password (optional)", 15f, caption).apply { labelFor = password.id })
            addView(password)
            space(10)
            addView(warning)
            addView(failure)
            space(10)
            addView(submit)
        }
        val content = column().apply {
            addView(ImageView(this@MainActivity).apply {
                setImageResource(R.drawable.harbor)
                (drawable as BitmapDrawable).isFilterBitmap = false
                adjustViewBounds = true
                scaleType = ImageView.ScaleType.FIT_CENTER
                importantForAccessibility = View.IMPORTANT_FOR_ACCESSIBILITY_NO
            }, -1, -2)
            addView(form)
        }
        root.addView(ScrollView(this).apply { addView(content) })
    }

    @Suppress("DEPRECATION")
    private fun scan() {
        val options = ScanOptions()
            .setDesiredBarcodeFormats(ScanOptions.QR_CODE)
            .setPrompt("Scan the Paseo daemon pairing QR code")
            .setBeepEnabled(false)
            .setOrientationLocked(false)
        startActivityForResult(options.createScanIntent(this), SCAN_REQUEST)
    }

    @Deprecated("Used by the QR scanner and image picker")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == PHOTO_REQUEST) {
            if (resultCode == RESULT_OK) data?.data?.let(::readPhoto)
            return
        }
        if (requestCode != SCAN_REQUEST) {
            super.onActivityResult(requestCode, resultCode, data)
            return
        }
        if (resultCode != RESULT_OK || data == null) return
        val link = ScanIntentResult.parseActivityResult(resultCode, data).contents ?: return
        endpointInput?.setText(link)
    }

    private fun showAddressError(message: String) {
        addressError.visibility = View.VISIBLE
        addressError.text = message
    }

    private fun readPhoto(uri: android.net.Uri) {
        val field = endpointInput ?: return
        val previousAddress = field.text.toString()
        Thread {
            val link = runCatching {
                val source = ImageDecoder.createSource(contentResolver, uri)
                val bitmap = ImageDecoder.decodeBitmap(source) { decoder, info, _ ->
                    decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                    decoder.setTargetSampleSize((maxOf(info.size.width, info.size.height) / 1600).coerceAtLeast(1))
                }
                val pixels = IntArray(bitmap.width * bitmap.height)
                bitmap.getPixels(pixels, 0, bitmap.width, 0, 0, bitmap.width, bitmap.height)
                val gray = RGBLuminanceSource(bitmap.width, bitmap.height, pixels)
                QRCodeReader().decode(BinaryBitmap(HybridBinarizer(gray))).text
            }.getOrNull()
            runOnUiThread {
                if (isDestroyed || endpointInput !== field || field.text.toString() != previousAddress) return@runOnUiThread
                if (link == null || exchange("connection_info", link) == null) {
                    showAddressError("No Paseo code found. Choose a clearer image or paste the pairing link.")
                } else {
                    field.setText(link)
                }
            }
        }.start()
    }

    private fun isLocal(host: String): Boolean {
        val address = host.lowercase().removeSurrounding("[", "]")
        return address.endsWith(".local") || address.endsWith(".lan") ||
            address.startsWith("10.") || address.startsWith("192.168.") ||
            (address.startsWith("172.") && address.split('.')[1].toIntOrNull() in 16..31) ||
            (address.contains(':') && listOf("fc", "fd", "fe80:").any { address.startsWith(it) })
    }

    override fun onRequestPermissionsResult(code: Int, permissions: Array<out String>, results: IntArray) {
        super.onRequestPermissionsResult(code, permissions, results)
        if (code == 1) {
            if (results.firstOrNull() == PackageManager.PERMISSION_GRANTED) afterPermission?.invoke()
            else login("Allow local network access to connect to this host.")
            afterPermission = null
        }
    }

    private fun loginPending() {
        endpointInput = null
        root.requestApplyInsets()
        root.removeAllViews()
        root.addView(label("Connecting…", 24f))
        root.addView(button("Cancel") { exchange("disconnect"); login() })
    }

    private fun directory() {
        selected = ""
        root.removeAllViews()
        root.addView(row().apply {
            fill(label("Agents", 30f))
            addView(button("Disconnect") {
                exchange("disconnect")
                drafts.clear()
                query = ""
                login()
            })
        })
        root.addView(SearchView(this).apply {
            isIconified = false
            queryHint = "Search agents and projects"
            setQuery(this@MainActivity.query, false)
            clearFocus()
            setOnQueryTextListener(object : SearchView.OnQueryTextListener {
                override fun onQueryTextSubmit(text: String) = false
                override fun onQueryTextChange(text: String): Boolean {
                    this@MainActivity.query = text
                    showAgents()
                    return true
                }
            })
        })
        list = ListView(this)
        root.fill(list)
        showAgents()
    }

    private class Rows(val entries: List<JSONObject>, val render: (JSONObject) -> View) : BaseAdapter() {
        override fun getCount() = entries.size
        override fun getItem(index: Int) = entries[index]
        override fun getItemId(index: Int) = index.toLong()
        override fun getView(index: Int, recycled: View?, parent: ViewGroup) = render(entries[index])
    }

    private fun entries(key: String) = snapshot.getJSONArray(key).let { array ->
        List(array.length()) { array.getJSONObject(it) }
    }

    private fun showAgents() {
        val agents = entries("agents").filter {
            it.getString("title").contains(query, true) || it.getString("project").contains(query, true)
        }
        val first = list.firstVisiblePosition
        val offset = list.getChildAt(0)?.top ?: 0
        list.adapter = Rows(agents) { agent ->
            column().apply {
                setPadding(0, dp(10), 0, dp(10))
                addView(label(agent.getString("title"), 18f).apply { maxLines = 2 })
                addView(row().apply {
                    fill(label(agent.getString("project"), 14f, muted))
                    addView(label(agent.getString("status"), 14f, accent))
                })
            }
        }
        list.setSelectionFromTop(first, offset)
        list.setOnItemClickListener { _, _, position, _ -> conversation(agents[position]) }
        if (agents.isEmpty()) {
            list.adapter = ArrayAdapter(this, android.R.layout.simple_list_item_1, listOf("No matching agents"))
            list.onItemClickListener = null
        }
    }

    private fun conversation(agent: JSONObject) {
        selected = agent.getString("id")
        previousLines = ""
        root.removeAllViews()
        root.addView(row().apply {
            addView(button("‹ Agents") { back() })
            fill(label(agent.getString("title"), 18f).apply { maxLines = 2 })
        })
        list = ListView(this).apply { divider = null }
        root.fill(list)
        notice = label("Loading…", 14f, muted)
        root.addView(notice)
        composer = EditText(this).apply {
            hint = "Message"
            maxLines = 6
            setText(drafts[selected])
        }
        send = button("Send") {
            val text = composer.text.toString()
            if (text.isNotBlank()) {
                sending = selected
                exchange("send", selected, text)
                send.isEnabled = false
                composer.isEnabled = false
            }
        }
        send.isEnabled = false
        root.addView(row().apply { fill(composer); addView(send) })
        exchange("open", selected)
    }

    private fun update(next: JSONObject) {
        val old = snapshot
        snapshot = next
        val error = next.getString("error")
        if (!next.getBoolean("connected")) {
            if (selected.isNotEmpty()) drafts[selected] = composer.text.toString()
            login(error)
            return
        }
        if (next.getString("accepted") != old.optString("accepted")) {
            drafts.remove(sending)
            if (sending.isNotEmpty() && sending == selected) composer.text.clear()
            sending = ""
        } else if (error.isNotEmpty() && next.getString("pending").isEmpty()) sending = ""
        if (!old.optBoolean("connected")) directory()
        else if (selected.isEmpty()) showAgents()
        else if (next.getString("selected") == selected) {
            send.isEnabled = sending.isEmpty()
            composer.isEnabled = sending != selected
            val lines = entries("lines")
            notice.text = when {
                error.isNotEmpty() -> error
                next.getBoolean("loading") -> "Loading…"
                lines.isEmpty() -> "No messages yet"
                else -> ""
            }
            notice.visibility = if (notice.text.isEmpty()) View.GONE else View.VISIBLE
            val content = next.getJSONArray("lines").toString()
            if (content == previousLines) return
            previousLines = content
            val follow = !list.canScrollVertically(1)
            val first = list.firstVisiblePosition
            val offset = list.getChildAt(0)?.top ?: 0
            list.adapter = Rows(lines) { line ->
                column().apply {
                    val role = line.getString("role")
                    addView(label(role, 14f, if (role == "You") accent else muted))
                    addView(label(line.getString("text")).apply { setTextIsSelectable(true) })
                }
            }
            if (follow) list.post { list.setSelection(lines.lastIndex.coerceAtLeast(0)) }
            else list.setSelectionFromTop(first, offset)
        }
    }
}
