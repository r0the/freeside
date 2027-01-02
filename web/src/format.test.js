import { describe, expect, it } from 'vitest'
import {
  availabilityInfo,
  formatBytes,
  formatDuration,
  formatRate,
  formatTokens,
  formatUptime,
} from './format'

describe('formatting helpers', () => {
  it('formats durations and rates', () => {
    expect(formatDuration(500)).toBe('500 ms')
    expect(formatDuration(65_000)).toBe('1 min 5 s')
    expect(formatRate(12.34)).toBe('12.3 tok/s')
    expect(formatTokens(1234.5)).toBe('1,234.5')
  })

  it('formats byte and uptime values', () => {
    expect(formatBytes(1024)).toBe('1.0 KB')
    expect(formatBytes(1024 ** 3)).toBe('1.00 GB')
    expect(formatUptime(90_061_000)).toBe('1d 1h 1m')
  })

  it('maps availability states to badges', () => {
    expect(availabilityInfo({ state: 'available' }).tone).toBe('success')
    expect(availabilityInfo({ state: 'failed' }).label).toBe('Error')
    expect(availabilityInfo(null).state).toBe('unknown')
  })
})
