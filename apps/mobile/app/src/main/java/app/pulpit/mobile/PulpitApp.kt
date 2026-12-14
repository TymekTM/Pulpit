package app.pulpit.mobile

import android.app.Application
import app.pulpit.mobile.state.Plog

class PulpitApp : Application() {
    override fun onCreate() {
        super.onCreate()
        Plog.init(this)
    }
}
