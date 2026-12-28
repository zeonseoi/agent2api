import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

function installI18nStub() {
  window.wbI18n = {
    t(key: string, params?: Record<string, string | number>) {
      if (!params) return key
      return key.replace(/\{(\w+)\}/g, (_, k: string) =>
        Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
      )
    },
    locale: () => 'zh-CN',
    rawLocale: () => 'zh-CN',
    setLocale: () => {},
    sweep: () => {},
    LOCALES: [],
  }
}

describe('侧栏网关无响应状态', () => {
  beforeEach(() => {
    vi.resetModules()
    document.body.innerHTML = '<div id="sidebar-status"></div>'
    installI18nStub()
    ;(window as unknown as { wbApp?: unknown }).wbApp = {
      toast: vi.fn(),
      renderTopbarStatus: vi.fn(),
    }
  })

  afterEach(() => {
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbApp?: unknown }).wbApp
    document.body.innerHTML = ''
  })

  it('看门狗标记无响应后显示「网关无响应」与「重启程序」按钮', async () => {
    const getBackendStatus = vi.fn()
      .mockResolvedValueOnce({ ready: true, phase: 'ready', port: 3065 })
      .mockResolvedValue({
        ready: false,
        phase: 'ready',
        port: 3065,
        failure: null,
        unresponsive: true,
      })
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      platform: 'windows',
      getBackendStatus,
      restartApp: vi.fn().mockResolvedValue({ restarting: true }),
      onBackendError: vi.fn(),
      onBackendReady: vi.fn(),
    }

    await import('./islands/port-panel')

    await vi.waitFor(() => {
      expect(document.getElementById('sidebar-status')?.textContent).toContain('网关运行中')
    })

    await window.wbPortPanel!.sync()

    await vi.waitFor(() => {
      expect(document.getElementById('sidebar-status')?.textContent).toContain('网关无响应')
    })
    const text = document.getElementById('sidebar-status')?.textContent || ''
    expect(text).toContain('重启程序')
    expect(getBackendStatus).toHaveBeenCalledTimes(2)
  })
})
