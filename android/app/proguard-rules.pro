# Code that only native code reaches through JNI: R8 cannot see those uses and would remove or
# rename it.

# btleplug's Java side and its vendored helper classes (see btleplug's README, "Android").
-keep class com.nonpolynomial.** { *; }
-keep class io.github.gedgygedgy.** { *; }

# Called by crates/app-android (setRunActive, shareReport); the native method is kept by the
# default rules.
-keepclassmembers class io.fennecpace.app.MainActivity {
    public void setRunActive(boolean);
    public void shareReport(java.lang.String);
}
