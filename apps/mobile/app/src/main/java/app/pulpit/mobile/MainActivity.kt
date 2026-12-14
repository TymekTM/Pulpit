package app.pulpit.mobile

import android.os.Bundle
import android.view.WindowManager
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalView
import androidx.compose.ui.res.stringResource
import androidx.lifecycle.*
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.lifecycle.viewmodel.compose.viewModel
import app.pulpit.mobile.state.*
import app.pulpit.mobile.ui.*

class MainActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContent {
            DeckboardTheme {
                val vm: PulpitViewModel = viewModel()
                val conn by vm.connState.collectAsState()
                val boards by vm.boards.collectAsState()
                val serverDown by vm.serverDown.collectAsState()
                val linkStandby by vm.linkStandby.collectAsState()
                val menuOpen by vm.menuOpen.collectAsState()
                val hapticConfig by vm.hapticConfig.collectAsState()
                val view = LocalView.current; val context = LocalContext.current
                val haptics = remember(view, context, hapticConfig) { AndroidHaptics({ view }, context) { hapticConfig } }

                CompositionLocalProvider(LocalHaptics provides haptics) {
                    val owner = LocalLifecycleOwner.current
                    DisposableEffect(owner) {
                        val obs = LifecycleEventObserver { _, ev ->
                            when (ev) { Lifecycle.Event.ON_START -> vm.onAppForeground(); Lifecycle.Event.ON_STOP -> vm.onAppBackground(); else -> {} }
                        }
                        owner.lifecycle.addObserver(obs)
                        onDispose { owner.lifecycle.removeObserver(obs) }
                    }

                    val board = showsBoard(conn, boards.isNotEmpty(), serverDown, menuOpen)
                    val keepOn = keepsScreenOn(board, linkStandby)
                    DisposableEffect(keepOn) {
                        Plog.i("MainActivity", "keep-screen-on=$keepOn (board=$board serverDown=$serverDown standby=$linkStandby conn=${conn::class.simpleName})")
                        if (keepOn) window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        else window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
                        onDispose {}
                    }

                    var confirmExit by remember { mutableStateOf(false) }
                    BackHandler(enabled = board || serverDown) { confirmExit = true }
                    if (confirmExit && (board || serverDown)) {
                        AlertDialog(
                            onDismissRequest = { confirmExit = false },
                            title = { Text(stringResource(R.string.main_exit_title)) },
                            text = { Text(stringResource(R.string.main_exit_message)) },
                            confirmButton = { TextButton({ confirmExit = false; vm.openMenu() }) { Text(stringResource(R.string.main_yes)) } },
                            dismissButton = { TextButton({ confirmExit = false }) { Text(stringResource(R.string.main_no)) } },
                        )
                    }

                    when {
                        serverDown -> ShutdownScreen(onTap = vm::reconnectFromShutdown)
                        board -> BoardScreen(vm)
                        else -> ConnectScreen(vm)
                    }
                }
            }
        }
    }
}
