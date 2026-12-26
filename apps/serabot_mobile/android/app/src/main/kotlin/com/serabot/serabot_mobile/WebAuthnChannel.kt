package com.serabot.serabot_mobile

import android.app.Activity
import androidx.credentials.CreatePublicKeyCredentialRequest
import androidx.credentials.Credential
import androidx.credentials.CredentialManager
import androidx.credentials.GetCredentialRequest
import androidx.credentials.GetPublicKeyCredentialOption
import androidx.credentials.PublicKeyCredential
import androidx.credentials.exceptions.CreateCredentialException
import androidx.credentials.exceptions.GetCredentialException
import androidx.credentials.exceptions.NoCredentialException
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/**
 * Native passkey provider for the `serabot/webauthn` method channel (0.75.7).
 *
 * The Dart side sends the server's WebAuthn ceremony options (already
 * unwrapped from the server's {"options": ...} envelope) and expects the
 * platform credential/assertion response back as a Map with base64url
 * fields, ready to POST to /v1/webauthn/register/verify or
 * /v1/approvals/{id}/webauthn-confirm.
 */
class WebAuthnChannel(private val activity: Activity) {
    private val credentialManager = CredentialManager.create(activity)
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Main.immediate)
    private var inFlight = false

    fun register(messenger: BinaryMessenger) {
        MethodChannel(messenger, CHANNEL).setMethodCallHandler { call, result ->
            when (call.method) {
                "createCredential" -> createCredential(call, result)
                "getAssertion" -> getAssertion(call, result)
                else -> result.notImplemented()
            }
        }
    }

    private fun createCredential(call: MethodCall, result: MethodChannel.Result) {
        val requestJson = optionsJson(call, result) ?: return
        val request = try {
            CreatePublicKeyCredentialRequest(requestJson = requestJson)
        } catch (e: Exception) {
            result.error("bad_args", "invalid registration options: ${e.message}", null)
            return
        }
        if (!beginCeremony(result)) return
        scope.launch {
            try {
                val response = credentialManager.createCredential(context = activity, request = request)
                // androidx.credentials 1.5.0: CreateCredentialResponse carries type+data,
                // not a Credential; rebuild it from the bundle.
                val credential = Credential.createFrom(response.type, response.data)
                returnPublicKey(credential, result)
            } catch (e: CreateCredentialException) {
                result.error("ceremony_failed", e.message ?: e.javaClass.simpleName, null)
            } catch (e: Exception) {
                result.error("ceremony_failed", e.message ?: e.javaClass.simpleName, null)
            } finally {
                inFlight = false
            }
        }
    }

    private fun getAssertion(call: MethodCall, result: MethodChannel.Result) {
        val requestJson = optionsJson(call, result) ?: return
        val request = try {
            GetCredentialRequest(listOf(GetPublicKeyCredentialOption(requestJson = requestJson)))
        } catch (e: Exception) {
            result.error("bad_args", "invalid assertion options: ${e.message}", null)
            return
        }
        if (!beginCeremony(result)) return
        scope.launch {
            try {
                val response = credentialManager.getCredential(context = activity, request = request)
                returnPublicKey(response.credential, result)
            } catch (e: GetCredentialException) {
                val code = if (e is NoCredentialException) "canceled" else "ceremony_failed"
                result.error(code, e.message ?: e.javaClass.simpleName, null)
            } catch (e: Exception) {
                result.error("ceremony_failed", e.message ?: e.javaClass.simpleName, null)
            } finally {
                inFlight = false
            }
        }
    }

    private fun returnPublicKey(credential: Credential, result: MethodChannel.Result) {
        if (credential is PublicKeyCredential) {
            result.success(jsonToMap(JSONObject(credential.authenticationResponseJson)))
        } else {
            result.error("ceremony_failed", "unexpected credential type: ${credential.type}", null)
        }
    }

    private fun beginCeremony(result: MethodChannel.Result): Boolean {
        if (inFlight) {
            result.error("busy", "a passkey ceremony is already running", null)
            return false
        }
        inFlight = true
        return true
    }

    /** Extract the options map; tolerate the old double-wrapped payload. */
    private fun optionsJson(call: MethodCall, result: MethodChannel.Result): String? {
        var options = call.argument<Map<String, Any?>>("options")
        if (options == null) {
            result.error("bad_args", "options required", null)
            return null
        }
        val nested = options["options"]
        if (nested is Map<*, *>) {
            @Suppress("UNCHECKED_CAST")
            options = nested as Map<String, Any?>
        }
        return JSONObject(options).toString()
    }

    private fun jsonToMap(json: JSONObject): Map<String, Any?> {
        val map = mutableMapOf<String, Any?>()
        val keys = json.keys()
        while (keys.hasNext()) {
            val key = keys.next()
            map[key] = jsonValue(json.get(key))
        }
        return map
    }

    private fun jsonValue(value: Any?): Any? = when (value) {
        null, JSONObject.NULL -> null
        is JSONObject -> jsonToMap(value)
        is JSONArray -> {
            val list = mutableListOf<Any?>()
            for (i in 0 until value.length()) {
                list.add(jsonValue(value.get(i)))
            }
            list
        }
        else -> value
    }

    companion object {
        private const val CHANNEL = "serabot/webauthn"
    }
}
