#!/usr/bin/env python3
"""Patches the `flutter create`-generated Android project for mu Mobile.

Run from mobile/mu_mobile. Every patch FAILS LOUDLY (exit 1) when its anchor is missing,
so a Flutter template change can never silently produce an unpatched APK.
"""
import re
import sys
from pathlib import Path


def die(msg: str) -> None:
    print(f"::error::patch_android: {msg}")
    sys.exit(1)


def replace_once(text: str, old: str, new: str, label: str) -> str:
    if text.count(old) != 1:
        die(f"anchor for '{label}' found {text.count(old)} times (expected 1): {old!r}")
    return text.replace(old, new, 1)


def regex_once(text: str, pattern: str, repl: str, label: str, flags: int = 0) -> str:
    out, n = re.subn(pattern, repl, text, count=0, flags=flags)
    if n != 1:
        die(f"pattern for '{label}' matched {n} times (expected 1): {pattern}")
    return out


def make_icons() -> None:
    from PIL import Image

    logo_path = Path("assets/mu-logo.png")
    if not logo_path.exists():
        die("assets/mu-logo.png is missing")
    logo = Image.open(logo_path).convert("RGBA")
    res_root = Path("android/app/src/main/res")

    def padded(size: int, scale: float, bg):
        canvas = Image.new("RGBA", (size, size), bg)
        inner = int(size * scale)
        resized = logo.resize((inner, inner), Image.Resampling.LANCZOS)
        off = ((size - inner) // 2, (size - inner) // 2)
        canvas.alpha_composite(resized, off)
        return canvas

    for folder, sz in [
        ("mipmap-mdpi", 48),
        ("mipmap-hdpi", 72),
        ("mipmap-xhdpi", 96),
        ("mipmap-xxhdpi", 144),
        ("mipmap-xxxhdpi", 192),
    ]:
        d = res_root / folder
        d.mkdir(parents=True, exist_ok=True)
        padded(sz, 0.72, (0, 0, 0, 255)).save(d / "ic_launcher.png")

    fg_dir = res_root / "drawable-nodpi"
    fg_dir.mkdir(parents=True, exist_ok=True)
    padded(432, 0.56, (0, 0, 0, 0)).save(fg_dir / "ic_launcher_foreground.png")

    val_dir = res_root / "values"
    val_dir.mkdir(parents=True, exist_ok=True)
    (val_dir / "ic_launcher_background.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        "<resources>\n"
        '    <color name="ic_launcher_background">#000000</color>\n'
        "</resources>\n",
        encoding="utf-8",
    )
    anydpi = res_root / "mipmap-anydpi-v26"
    anydpi.mkdir(parents=True, exist_ok=True)
    (anydpi / "ic_launcher.xml").write_text(
        '<?xml version="1.0" encoding="utf-8"?>\n'
        '<adaptive-icon xmlns:android="http://schemas.android.com/apk/res/android">\n'
        '    <background android:drawable="@color/ic_launcher_background"/>\n'
        '    <foreground android:drawable="@drawable/ic_launcher_foreground"/>\n'
        "</adaptive-icon>\n",
        encoding="utf-8",
    )


STAT_ICON = """<?xml version="1.0" encoding="utf-8"?>
<!-- Monochrome (white on transparent) notification small icon: a ring around a mu glyph. -->
<vector xmlns:android="http://schemas.android.com/apk/res/android"
    android:width="24dp"
    android:height="24dp"
    android:viewportWidth="24"
    android:viewportHeight="24">
    <path
        android:strokeColor="#FFFFFFFF"
        android:strokeWidth="1.5"
        android:pathData="M12,2.5 A9.5,9.5 0 1,0 12.01,2.5 Z"/>
    <path
        android:strokeColor="#FFFFFFFF"
        android:strokeWidth="2"
        android:strokeLineCap="round"
        android:strokeLineJoin="round"
        android:pathData="M8.5,7 V17.5 M8.5,12.5 C8.5,17.5 15.5,17.5 15.5,12.5 V7"/>
</vector>
"""


def make_stat_icon() -> None:
    d = Path("android/app/src/main/res/drawable")
    d.mkdir(parents=True, exist_ok=True)
    (d / "ic_stat_mu.xml").write_text(STAT_ICON, encoding="utf-8")


def patch_manifest() -> None:
    p = Path("android/app/src/main/AndroidManifest.xml")
    if not p.exists():
        die(f"{p} not found")
    m = p.read_text(encoding="utf-8")
    m = regex_once(m, r'android:label="[^"]*"', 'android:label="mu"', "app label")
    # The device identity key lives in app files: never back it up / restore it elsewhere.
    m = re.sub(r'\s+android:(allowBackup|fullBackupContent)="[^"]*"', "", m)
    inject = []
    if "android.permission.INTERNET" not in m:
        inject.append('    <uses-permission android:name="android.permission.INTERNET"/>')
    if "android.permission.CAMERA" not in m:
        inject.append('    <uses-permission android:name="android.permission.CAMERA"/>')
    if "android.hardware.camera" not in m:
        inject.append('    <uses-feature android:name="android.hardware.camera" android:required="false"/>')
    # Predictive back: add the attribute only when the generated manifest does not carry it
    # already (a duplicate attribute breaks the manifest merge).
    back = (
        ""
        if "enableOnBackInvokedCallback" in m
        else ' android:enableOnBackInvokedCallback="true"'
    )
    m = replace_once(
        m,
        "<application",
        ("\n".join(inject) + "\n    " if inject else "")
        + '<application android:allowBackup="false" android:fullBackupContent="false"'
        + back,
        "application tag",
    )
    # Notifications + foreground service (flutter_local_notifications, flutter_foreground_task).
    # No exact alarms, no boot receiver.
    perms = [
        "android.permission.POST_NOTIFICATIONS",
        "android.permission.FOREGROUND_SERVICE",
        "android.permission.FOREGROUND_SERVICE_DATA_SYNC",
        "android.permission.WAKE_LOCK",
    ]
    lines = [
        f'    <uses-permission android:name="{x}"/>' for x in perms if x not in m
    ]
    if lines:
        m = replace_once(m, "<application", "\n".join(lines) + "\n    <application", "notification permissions")
    if "flutter_foreground_task.service.ForegroundService" not in m:
        m = replace_once(
            m,
            "</application>",
            '    <service\n'
            '            android:name="com.pravera.flutter_foreground_task.service.ForegroundService"\n'
            '            android:foregroundServiceType="dataSync"\n'
            '            android:stopWithTask="true"\n'
            '            android:exported="false"/>\n'
            "    </application>",
            "foreground service declaration",
        )
    p.write_text(m, encoding="utf-8")
    for needle in (
        'android:allowBackup="false"',
        'android:fullBackupContent="false"',
        "android.permission.INTERNET",
        "android.permission.CAMERA",
        *perms,
        'android:foregroundServiceType="dataSync"',
        'android:stopWithTask="true"',
        "enableOnBackInvokedCallback",
    ):
        if needle not in m:
            die(f"manifest verification failed: {needle} missing")
    app_tag = re.search(r"<application\b[^>]*>", m)
    if app_tag and app_tag.group(0).count("android:enableOnBackInvokedCallback=") > 1:
        die("manifest verification failed: duplicate enableOnBackInvokedCallback on <application>")


def patch_proguard() -> None:
    Path("android/app/proguard-rules.pro").write_text(
        "-keep class dev.steenbakker.mobile_scanner.** { *; }\n"
        "-keep class com.google.mlkit.** { *; }\n"
        "-keep class com.google.android.gms.internal.mlkit_vision_barcode.** { *; }\n"
        "-keep class androidx.camera.** { *; }\n"
        "-keepattributes *Annotation*,Signature\n",
        encoding="utf-8",
    )


KTS_LOAD = """val keystorePropertiesFile = rootProject.file("key.properties")
// Parsed with the Kotlin stdlib on purpose: inside a Gradle Kotlin script the
// name `java` resolves to the Java plugin extension, so `java.util.Properties`
// does not compile.
val keystoreProperties: Map<String, String> =
    if (keystorePropertiesFile.exists()) {
        keystorePropertiesFile.readLines()
            .map { it.trim() }
            .filter { it.isNotEmpty() && !it.startsWith("#") && it.contains("=") }
            .associate { it.substringBefore("=").trim() to it.substringAfter("=").trim() }
    } else {
        emptyMap()
    }

"""

KTS_SIGNING = """    signingConfigs {
        create("release") {
            if (keystorePropertiesFile.exists()) {
                keyAlias = keystoreProperties["keyAlias"] as String
                keyPassword = keystoreProperties["keyPassword"] as String
                storeFile = file(keystoreProperties["storeFile"] as String)
                storePassword = keystoreProperties["storePassword"] as String
            }
        }
    }
"""

GROOVY_LOAD = """def keystorePropertiesFile = rootProject.file("key.properties")
def keystoreProperties = new java.util.Properties()
if (keystorePropertiesFile.exists()) {
    keystorePropertiesFile.withInputStream { keystoreProperties.load(it) }
}

"""

GROOVY_SIGNING = """    signingConfigs {
        release {
            if (keystorePropertiesFile.exists()) {
                keyAlias keystoreProperties['keyAlias']
                keyPassword keystoreProperties['keyPassword']
                storeFile file(keystoreProperties['storeFile'])
                storePassword keystoreProperties['storePassword']
            }
        }
    }
"""


DESUGAR_VERSION = "2.1.5"


def patch_gradle() -> None:
    kts = Path("android/app/build.gradle.kts")
    groovy = Path("android/app/build.gradle")
    if kts.exists():
        t = kts.read_text(encoding="utf-8")
        # flutter_local_notifications needs core library desugaring.
        # Each step is skipped when its marker is already present, so re-running is a no-op.
        if "isCoreLibraryDesugaringEnabled" not in t:
            t = regex_once(t, r"compileOptions\s*\{", "compileOptions {\n        isCoreLibraryDesugaringEnabled = true", "compileOptions (kts)")
        if "coreLibraryDesugaring(" not in t:
            dep = f'    coreLibraryDesugaring("com.android.tools:desugar_jdk_libs:{DESUGAR_VERSION}")\n'
            if re.search(r"^dependencies\s*\{", t, re.M):
                t = regex_once(t, r"^dependencies\s*\{\n", "dependencies {\n" + dep, "dependencies (kts)", re.M)
            else:
                t = t.rstrip("\n") + "\n\ndependencies {\n" + dep + "}\n"
        if "keystorePropertiesFile" not in t:
            t = regex_once(t, r"^android\s*\{", KTS_LOAD + "android {\n" + KTS_SIGNING, "android block (kts)", re.M)
            t = regex_once(
                t,
                r'signingConfig\s*=\s*signingConfigs\.getByName\("debug"\)',
                'signingConfig = if (keystorePropertiesFile.exists()) signingConfigs.getByName("release") else signingConfigs.getByName("debug")\n'
                "            isMinifyEnabled = false\n"
                "            isShrinkResources = false\n"
                '            proguardFiles(getDefaultProguardFile("proguard-android-optimize.txt"), "proguard-rules.pro")',
                "release signingConfig (kts)",
            )
        kts.write_text(t, encoding="utf-8")
    elif groovy.exists():
        t = groovy.read_text(encoding="utf-8")
        if "coreLibraryDesugaringEnabled" not in t:
            t = regex_once(t, r"compileOptions\s*\{", "compileOptions {\n        coreLibraryDesugaringEnabled true", "compileOptions (groovy)")
        if "coreLibraryDesugaring '" not in t:
            dep = f"    coreLibraryDesugaring 'com.android.tools:desugar_jdk_libs:{DESUGAR_VERSION}'\n"
            if re.search(r"^dependencies\s*\{", t, re.M):
                t = regex_once(t, r"^dependencies\s*\{\n", "dependencies {\n" + dep, "dependencies (groovy)", re.M)
            else:
                t = t.rstrip("\n") + "\n\ndependencies {\n" + dep + "}\n"
        if "keystorePropertiesFile" not in t:
            t = regex_once(t, r"^android\s*\{", GROOVY_LOAD + "android {\n" + GROOVY_SIGNING, "android block (groovy)", re.M)
            t = regex_once(
                t,
                r"signingConfig\s*=?\s*signingConfigs\.debug",
                "signingConfig keystorePropertiesFile.exists() ? signingConfigs.release : signingConfigs.debug\n"
                "            minifyEnabled false\n"
                "            shrinkResources false\n"
                "            proguardFiles getDefaultProguardFile('proguard-android-optimize.txt'), 'proguard-rules.pro'",
                "release signingConfig (groovy)",
            )
        groovy.write_text(t, encoding="utf-8")
    else:
        die("neither android/app/build.gradle.kts nor build.gradle exists")


MAIN_ACTIVITY_KT = """package __PACKAGE__

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.res.Configuration
import android.hardware.display.DisplayManager
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.view.Display
import io.flutter.embedding.android.FlutterActivity

class MainActivity : FlutterActivity() {
    private var displayManager: DisplayManager? = null
    private var displayListenerRegistered = false
    private var powerSaveReceiverRegistered = false

    private val displayListener = object : DisplayManager.DisplayListener {
        override fun onDisplayAdded(displayId: Int) = Unit
        override fun onDisplayRemoved(displayId: Int) = Unit
        override fun onDisplayChanged(displayId: Int) {
            if (displayId == currentDisplayId()) {
                updateDisplayRefreshRate()
            }
        }
    }

    private val powerSaveReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action == PowerManager.ACTION_POWER_SAVE_MODE_CHANGED) {
                updateDisplayRefreshRate()
            }
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        updateDisplayRefreshRate()
    }

    override fun onResume() {
        super.onResume()
        registerDisplayListeners()
        updateDisplayRefreshRate()
    }

    override fun onPause() {
        unregisterDisplayListeners()
        super.onPause()
    }

    override fun onDestroy() {
        unregisterDisplayListeners()
        super.onDestroy()
    }

    override fun onConfigurationChanged(newConfig: Configuration) {
        super.onConfigurationChanged(newConfig)
        updateDisplayRefreshRate()
    }

    private fun currentDisplay(): Display? {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            display?.let { return it }
        }
        @Suppress("DEPRECATION")
        return windowManager?.defaultDisplay
    }

    private fun currentDisplayId(): Int? = runCatching {
        currentDisplay()?.displayId
    }.getOrNull()

    private fun registerDisplayListeners() {
        runCatching {
            if (!displayListenerRegistered) {
                val dm = displayManager ?: getSystemService(DisplayManager::class.java)
                displayManager = dm
                if (dm != null) {
                    dm.registerDisplayListener(displayListener, Handler(Looper.getMainLooper()))
                    displayListenerRegistered = true
                }
            }
        }
        runCatching {
            if (!powerSaveReceiverRegistered) {
                val filter = IntentFilter(PowerManager.ACTION_POWER_SAVE_MODE_CHANGED)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    registerReceiver(powerSaveReceiver, filter, Context.RECEIVER_NOT_EXPORTED)
                } else {
                    @Suppress("DEPRECATION")
                    registerReceiver(powerSaveReceiver, filter)
                }
                powerSaveReceiverRegistered = true
            }
        }
    }

    private fun unregisterDisplayListeners() {
        runCatching {
            if (displayListenerRegistered) {
                displayManager?.unregisterDisplayListener(displayListener)
                displayListenerRegistered = false
            }
        }
        runCatching {
            if (powerSaveReceiverRegistered) {
                unregisterReceiver(powerSaveReceiver)
                powerSaveReceiverRegistered = false
            }
        }
    }

    private fun updateDisplayRefreshRate() {
        runCatching {
            val win = window ?: return
            val powerManager = getSystemService(PowerManager::class.java)
            val powerSave = powerManager?.isPowerSaveMode == true

            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.VANILLA_ICE_CREAM) {
                win.setFrameRatePowerSavingsBalanced(true)
                win.setFrameRateBoostOnTouchEnabled(!powerSave)
            }

            val targetDisplay = currentDisplay()

            var desiredModeId = 0
            var desiredRefreshRate = 0f

            if (!powerSave && targetDisplay != null) {
                val currentMode = targetDisplay.mode
                val bestMode = targetDisplay.supportedModes
                    .asSequence()
                    .filter {
                        it.physicalWidth == currentMode.physicalWidth &&
                            it.physicalHeight == currentMode.physicalHeight
                    }
                    .maxByOrNull { it.refreshRate }
                if (bestMode != null) {
                    desiredModeId = bestMode.modeId
                    desiredRefreshRate = bestMode.refreshRate
                }
            }

            val attrs = win.attributes
            @Suppress("DEPRECATION")
            val changed = attrs.preferredDisplayModeId != desiredModeId ||
                attrs.preferredRefreshRate != desiredRefreshRate
            if (changed) {
                attrs.preferredDisplayModeId = desiredModeId
                @Suppress("DEPRECATION")
                attrs.preferredRefreshRate = desiredRefreshRate
                win.attributes = attrs
            }
        }
    }
}
"""


def patch_main_activity() -> None:
    kotlin_root = Path("android/app/src/main/kotlin")
    if not kotlin_root.exists():
        die(f"{kotlin_root} not found")
    matches = list(kotlin_root.rglob("MainActivity.kt"))
    if len(matches) != 1:
        die(f"expected 1 MainActivity.kt under {kotlin_root}, found {len(matches)}")
    p = matches[0]
    t = p.read_text(encoding="utf-8")
    pkg_match = re.search(r"^package\s+([A-Za-z0-9_.]+)\s*$", t, re.M)
    if not pkg_match:
        die(f"package declaration missing in {p}")
    package_name = pkg_match.group(1)
    if "private fun updateDisplayRefreshRate()" in t:
        return
    if "import io.flutter.embedding.android.FlutterActivity" not in t:
        die(f"expected FlutterActivity import missing in {p}")
    if not re.search(r"^\s*class\s+MainActivity\s*:\s*FlutterActivity\(\s*\)\s*$", t, re.M):
        die(f"expected 'class MainActivity : FlutterActivity()' anchor missing in {p}")
    out = MAIN_ACTIVITY_KT.replace("__PACKAGE__", package_name)
    p.write_text(out, encoding="utf-8")
    for needle in (
        f"package {package_name}",
        "class MainActivity : FlutterActivity()",
        "preferredDisplayModeId",
        "isPowerSaveMode",
    ):
        if needle not in out:
            die(f"MainActivity verification failed: {needle} missing")


def main() -> None:
    make_icons()
    make_stat_icon()
    patch_manifest()
    patch_proguard()
    patch_gradle()
    patch_main_activity()
    print("patch_android: all patches applied")


if __name__ == "__main__":
    main()
