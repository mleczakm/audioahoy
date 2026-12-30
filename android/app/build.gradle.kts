import java.util.Properties

plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "app.soundferry"
    compileSdk = 35
    ndkVersion = "27.2.12479018"

    defaultConfig {
        minSdk = 28
        targetSdk = 35
        versionCode = (System.getenv("VERSION_CODE") ?: "1").toInt()
        versionName = System.getenv("VERSION") ?: "0.1.0"
        ndk { abiFilters += listOf("arm64-v8a", "armeabi-v7a", "x86_64") }
    }
    // A single Kotlin package and JNI bridge serve every distribution.
    buildFeatures { buildConfig = true }
    flavorDimensions += "brand"
    sourceSets.getByName("main").assets.srcDir(rootDir.parentFile.resolve("i18n"))
    val brands = rootDir.parentFile.resolve("brands")
    brands.listFiles()!!.filter { it.resolve("brand.properties").isFile }.sortedBy { it.name }.forEach { dir ->
        val props = Properties().apply { dir.resolve("brand.properties").inputStream().use { load(it) } }
        fun prop(key: String) = requireNotNull(props.getProperty(key)) { "Missing $key in $dir" }
        productFlavors.create(dir.name) {
            dimension = "brand"
            applicationId = prop("id")
            resValue("string", "app_name", prop("name"))
            resValue("color", "background", "#" + prop("background"))
            resValue("color", "icon", "#" + prop("tile"))
            resValue("color", "lamp", "#" + prop("accent"))
            buildConfigField("String", "DEFAULT_LANGUAGE", "\"" + prop("locale") + "\"")
            for (key in listOf("background", "card", "field", "muted", "accent")) {
                buildConfigField("int", key.uppercase(), "0xFF" + prop(key))
            }
        }
        sourceSets.getByName(dir.name).res.srcDir(dir.resolve("res"))
    }
    // Set these four variables (as CI secrets) to sign with your own key.
    // Without them the build uses the debug key.
    val keystore = System.getenv("ANDROID_KEYSTORE")?.takeIf { it.isNotEmpty() }
    if (keystore != null) {
        signingConfigs.create("release") {
            storeFile = file(keystore)
            storePassword = System.getenv("ANDROID_KEYSTORE_PASSWORD")
            keyAlias = System.getenv("ANDROID_KEY_ALIAS")
            keyPassword = System.getenv("ANDROID_KEY_PASSWORD")
        }
    }
    buildTypes {
        release {
            isMinifyEnabled = false
            signingConfig = signingConfigs.getByName(if (keystore != null) "release" else "debug")
        }
    }
    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }
    kotlinOptions { jvmTarget = "17" }
}

/** Compiles the Rust library for every phone type and puts it where the APK expects it. */
val cargoNdk by tasks.registering(Exec::class) {
    workingDir = rootDir.parentFile
    environment("ANDROID_NDK_HOME", android.ndkDirectory.path)
    commandLine(
        "cargo", "ndk", "-t", "arm64-v8a", "-t", "armeabi-v7a", "-t", "x86_64", "--platform", "28",
        "-o", file("src/main/jniLibs").path, "build", "--release", "-p", "soundferry-android",
    )
}
tasks.named("preBuild") { dependsOn(cargoNdk) }
