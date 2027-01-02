import { describe, expect, it } from 'vitest'
import { mount } from '@vue/test-utils'
import UiBadge from './UiBadge.vue'
import UiButton from './UiButton.vue'
import UiDefinitionList from './UiDefinitionList.vue'
import UiProgress from './UiProgress.vue'
import UiSummaryCard from './UiSummaryCard.vue'
import UiDialog from './UiDialog.vue'

describe('reusable UI components', () => {
  it('renders button variants and emits clicks', async () => {
    const wrapper = mount(UiButton, { props: { variant: 'primary', size: 'small' }, slots: { default: 'Save' } })
    expect(wrapper.classes()).toContain('button-primary')
    expect(wrapper.classes()).toContain('button-small')
    await wrapper.trigger('click')
    expect(wrapper.emitted('click')).toHaveLength(1)
  })

  it('renders badges and summary values', () => {
    expect(mount(UiBadge, { props: { text: 'Ready', tone: 'success' } }).classes()).toContain('badge-success')
    const card = mount(UiSummaryCard, { props: { label: 'Requests', value: 4, detail: 'session' } })
    expect(card.text()).toContain('Requests')
    expect(card.text()).toContain('4')
  })

  it('supports determinate and indeterminate progress', () => {
    const determinate = mount(UiProgress, { props: { value: 45, label: 'Download' } })
    expect(determinate.find('[role="progressbar"]').attributes('aria-valuenow')).toBe('45')
    const indeterminate = mount(UiProgress, { props: { value: null, label: 'Download' } })
    expect(indeterminate.classes()).toContain('download-progress-indeterminate')
  })

  it('recursively renders definition values without HTML', () => {
    const wrapper = mount(UiDefinitionList, { props: { value: { nested: ['<safe>'] } } })
    expect(wrapper.text()).toContain('nested')
    expect(wrapper.text()).toContain('<safe>')
    expect(wrapper.find('safe').exists()).toBe(false)
  })

  it('renders an accessible reka-ui dialog', async () => {
    const wrapper = mount(UiDialog, {
      props: { open: true, title: 'Confirm action', description: 'Please confirm' },
      slots: { default: '<p>Dialog body</p>' },
      attachTo: document.body,
    })
    await wrapper.vm.$nextTick()
    expect(document.body.textContent).toContain('Confirm action')
    expect(document.body.textContent).toContain('Dialog body')
    wrapper.unmount()
  })
})
