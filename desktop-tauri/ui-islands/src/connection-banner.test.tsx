import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

type Bridge = {
  platform?: string
  target?: { id: string; base: string; name: string } | null
  getBackendStatus?: () => Promise<unknown>
  onBackendError?: (callback: (payload: unknown) => void) => (() => void) | void
  onBackendReady?: (callback: () => void) => (() => void) | void
  restartApp?: () => Promise<unknown>
}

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

function setBridge(bridge?: Bridge) {
  ;(window as unknown as { workbuddyDesktop?: Bridge }).workbuddyDesktop = bridge
}

/** 每次重置模块并重新导入 React，保证测试里的 createRoot 与提示条组件共用同一份 React 实例 */
async function mountBanner() {
  vi.resetModules()
  const React = await import('react')
  const { createRoot } = await import('react-dom/client')
  const { ConnectionBanner } = await import('./connection-banner')
  const container = document.createElement('div')
  document.body.appendChild(container)
  const root = createRoot(container)
  await React.act(async () => {
    root.render(React.createElement(ConnectionBanner))
    await Promise.resolve()
  })
  return {
    container,
    act: React.act,
    unmount: async () => {
      await React.act(async () => { root.unmount() })
      container.remove()
    },
  }
}

function buttonByText(container: HTMLElement, text: string): HTMLButtonElement | undefined {
  return Array.from(container.querySelectorAll('button')).find(button => button.textContent?.trim() === text)
}

describe('ConnectionBanner 失败态的重试按钮', () => {
  beforeEach(() => {
    installI18nStub()
    ;(window as unknown as { wbApp?: unknown }).wbApp = { toast: vi.fn() }
  })

  afterEach(() => {
    setBridge(undefined)
  })

  it('本地桌面启动失败时按钮改为「重启程序」，点击触发 restartApp 而不是重新探测', async () => {
    const getBackendStatus = vi.fn().mockResolvedValue({
      ready: false,
      phase: 'failed',
      failure: { label: '端口被占用', message: '端口 3065 被占用' },
    })
    const restartApp = vi.fn().mockResolvedValue({ restarting: true })
    setBridge({ platform: 'windows', target: null, getBackendStatus, restartApp })

    const { container, act, unmount } = await mountBanner()

    const restartButton = buttonByText(container, '重启程序')
    expect(restartButton).toBeTruthy()
    expect(buttonByText(container, '重试')).toBeUndefined()
    const probesBeforeClick = getBackendStatus.mock.calls.length

    await act(async () => {
      restartButton!.click()
      await Promise.resolve()
    })

    expect(restartApp).toHaveBeenCalledTimes(1)
    expect(getBackendStatus.mock.calls.length).toBe(probesBeforeClick)
    await unmount()
  })

  it('网页/远端模式下失败仍显示「重试」并重新探测', async () => {
    const getBackendStatus = vi.fn().mockResolvedValue({
      ready: false,
      phase: 'failed',
      failure: { label: '网关启动失败', message: '启动失败' },
    })
    setBridge({ platform: 'web', getBackendStatus })

    const { container, act, unmount } = await mountBanner()

    const retryButton = buttonByText(container, '重试')
    expect(retryButton).toBeTruthy()
    expect(buttonByText(container, '重启程序')).toBeUndefined()
    const probesBeforeClick = getBackendStatus.mock.calls.length

    await act(async () => {
      retryButton!.click()
      await Promise.resolve()
    })

    expect(getBackendStatus.mock.calls.length).toBeGreaterThan(probesBeforeClick)
    await unmount()
  })
})
