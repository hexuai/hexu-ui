#define COBJMACROS
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <objbase.h>
#include <mmdeviceapi.h>
#include <endpointvolume.h>

/* Explicit COM GUIDs avoid uuid.lib / initguid.h differences across MSVC and MinGW toolchains. */
static const GUID HEXU_UI_CLSID_MMDeviceEnumerator = {
    0xbcde0395, 0xe52f, 0x467c, {0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e}
};
static const GUID HEXU_UI_IID_IMMDeviceEnumerator = {
    0xa95664d2, 0x9614, 0x4f35, {0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6}
};
static const GUID HEXU_UI_IID_IAudioEndpointVolume = {
    0x5cdf2c82, 0x841e, 0x4546, {0x97, 0x22, 0x0c, 0xf7, 0x40, 0x78, 0x22, 0x9a}
};

static int open_default_endpoint_volume(
    IAudioEndpointVolume **out_volume,
    int *should_uninit
) {
    *out_volume = NULL;
    *should_uninit = 0;

    HRESULT hr = CoInitializeEx(NULL, COINIT_MULTITHREADED);
    if (hr == S_OK || hr == S_FALSE) {
        *should_uninit = 1;
    } else if (hr != RPC_E_CHANGED_MODE) {
        return -1;
    }

    IMMDeviceEnumerator *enumerator = NULL;
    IMMDevice *device = NULL;
    IAudioEndpointVolume *volume = NULL;

    hr = CoCreateInstance(
        &HEXU_UI_CLSID_MMDeviceEnumerator,
        NULL,
        CLSCTX_ALL,
        &HEXU_UI_IID_IMMDeviceEnumerator,
        (void **)&enumerator
    );
    if (FAILED(hr) || enumerator == NULL) {
        goto fail;
    }

    hr = IMMDeviceEnumerator_GetDefaultAudioEndpoint(enumerator, eRender, eConsole, &device);
    if (FAILED(hr) || device == NULL) {
        goto fail;
    }

    hr = IMMDevice_Activate(
        device,
        &HEXU_UI_IID_IAudioEndpointVolume,
        CLSCTX_ALL,
        NULL,
        (void **)&volume
    );
    if (FAILED(hr) || volume == NULL) {
        goto fail;
    }

    IMMDevice_Release(device);
    IMMDeviceEnumerator_Release(enumerator);
    *out_volume = volume;
    return 0;

fail:
    if (volume != NULL) {
        IAudioEndpointVolume_Release(volume);
    }
    if (device != NULL) {
        IMMDevice_Release(device);
    }
    if (enumerator != NULL) {
        IMMDeviceEnumerator_Release(enumerator);
    }
    if (*should_uninit) {
        CoUninitialize();
        *should_uninit = 0;
    }
    return -1;
}

int hexu_ui_windows_get_output_muted(void) {
    IAudioEndpointVolume *volume = NULL;
    int should_uninit = 0;
    if (open_default_endpoint_volume(&volume, &should_uninit) != 0) {
        return -1;
    }

    BOOL muted = FALSE;
    HRESULT hr = IAudioEndpointVolume_GetMute(volume, &muted);
    IAudioEndpointVolume_Release(volume);
    if (should_uninit) {
        CoUninitialize();
    }
    if (FAILED(hr)) {
        return -1;
    }
    return muted ? 1 : 0;
}

int hexu_ui_windows_set_output_muted(int muted) {
    IAudioEndpointVolume *volume = NULL;
    int should_uninit = 0;
    if (open_default_endpoint_volume(&volume, &should_uninit) != 0) {
        return -1;
    }

    HRESULT hr = IAudioEndpointVolume_SetMute(volume, muted ? TRUE : FALSE, NULL);
    IAudioEndpointVolume_Release(volume);
    if (should_uninit) {
        CoUninitialize();
    }
    return FAILED(hr) ? -1 : 0;
}
