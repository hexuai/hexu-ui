plugins {
    id("com.android.application") version "9.5.1"
}
android {
    sourceSets["main"].res.srcDir("../art")
    namespace = "ai.hexu.mobile"
    compileSdk {
        version = release(37) { minorApiLevel = 2 }
    }
    defaultConfig {
        applicationId = "ai.hexu.mobile"
        minSdk = 28
        targetSdk = 37
        versionCode = 1
        versionName = "0.1.0"
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.18.0")
    implementation("com.journeyapps:zxing-android-embedded:4.3.0")
}
