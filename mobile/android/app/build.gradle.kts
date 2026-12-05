plugins {
    id("com.android.application")
    id("org.jetbrains.kotlin.android")
}

android {
    namespace = "org.konnext.Konnext"
    compileSdk = 35

    defaultConfig {
        applicationId = "org.konnext.Konnext"
        minSdk = 29
        targetSdk = 35
        versionCode = 1
        versionName = "0.1.0"
        testInstrumentationRunner = "androidx.test.runner.AndroidJUnitRunner"
    }

    flavorDimensions += "edition"
    productFlavors {
        create("standard") {
            dimension = "edition"
            applicationId = "org.konnext.Konnext"
            buildConfigField("String", "EDITION", "\"standard\"")
            buildConfigField("boolean", "ALLOW_TELEPHONY", "false")
            buildConfigField("boolean", "IS_TV", "false")
        }
        create("full") {
            dimension = "edition"
            applicationId = "org.konnext.Konnext.full"
            buildConfigField("String", "EDITION", "\"full\"")
            buildConfigField("boolean", "ALLOW_TELEPHONY", "true")
            buildConfigField("boolean", "IS_TV", "false")
        }
        create("tv") {
            dimension = "edition"
            applicationId = "org.konnext.Konnext.tv"
            buildConfigField("String", "EDITION", "\"tv\"")
            buildConfigField("boolean", "ALLOW_TELEPHONY", "false")
            buildConfigField("boolean", "IS_TV", "true")
        }
    }

    buildTypes {
        release {
            isMinifyEnabled = false
            proguardFiles(
                getDefaultProguardFile("proguard-android-optimize.txt"),
                "proguard-rules.pro",
            )
        }
        debug {
            isMinifyEnabled = false
        }
    }

    compileOptions {
        sourceCompatibility = JavaVersion.VERSION_17
        targetCompatibility = JavaVersion.VERSION_17
    }

    kotlinOptions {
        jvmTarget = "17"
    }

    buildFeatures {
        buildConfig = true
    }

    sourceSets {
        getByName("main") {
            jniLibs.srcDirs("src/main/jniLibs")
        }
    }

    testOptions {
        unitTests {
            isReturnDefaultValues = true
        }
    }

    lint {
        abortOnError = true
        checkReleaseBuilds = false
        disable += setOf("MissingTranslation", "GradleDependency")
    }
}

dependencies {
    implementation("androidx.core:core-ktx:1.15.0")
    implementation("androidx.appcompat:appcompat:1.7.0")
    implementation("androidx.biometric:biometric:1.1.0")
    implementation("androidx.documentfile:documentfile:1.0.1")
    implementation("com.google.android.material:material:1.12.0")

    testImplementation("junit:junit:4.13.2")
}
