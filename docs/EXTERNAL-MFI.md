# Wired CarPlay with a local MFi service

Leave `carPlayMfiEndpoint` empty for the standard local files, I²C or LIVI Link setup.
If the head unit already runs a trusted device-backed service, use its **actual** loopback
address and port in the existing configuration. For example, a service on port 15000
would use this field.

```json
{
  "carPlayMfiEndpoint": "127.0.0.1:15000"
}
```

Only literal `127.0.0.1` or `[::1]` with a nonzero port is accepted. Confirm which
process owns that port before enabling it. The app does not install a service or provide
an identity. The helper receives the setting as `LIVI_MFI_ENDPOINT`.

## Startup and recovery

The helper waits for protocol version 2 or 3 before starting a wired session. If the
service starts late, the helper retries in the background with increasing delays up to
15 seconds. During that wait the rest of the helper can start. An invalid address or
unsupported version keeps wired sessions blocked. Restart the helper after correcting
the service or change the setting. A configured endpoint never falls back to a different
provider. Clear the field to return to standard detection.

The Linux phone scan skips USB adapters with an ADB interface, including devices with
an Apple vendor ID. The service and the phone must be recognised separately.

## Checks before daily use

1. Start with the iPhone already connected and verify projection after a cold boot.
2. Verify touch, music playback, microphone input and call audio while parked.
3. Unplug and reconnect the phone. Confirm that touch and audio return.
4. Repeat with the local service starting after LIVI. Verify the helper reports readiness
   and CarPlay opens without restarting the app.

A successful protocol check alone does not establish phone acceptance or audio operation.
The experimental stock wireless relay and dongle startup scripts remain outside this build.
