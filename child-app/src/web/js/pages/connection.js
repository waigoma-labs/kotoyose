import { text } from '../text.js';
import { confirmAction, byId, message } from '../view.js';
import { api, operate } from '../session.js';
import { refreshStatus, statusRequest } from '../status.js';
import { loadSettings } from './settings.js';

export async function confirmInterruption(link) {
  link ??= await refreshStatus();
  if (!link.work) return false;
  return await confirmAction(text.confirmInterrupt(link.work)) ? true : null;
}

byId('refresh-status').onclick = (event) => operate('status-message', event.currentTarget, refreshStatus);

byId('enroll-form').onsubmit = (event) => {
  event.preventDefault();
  operate('enroll-message', event.submitter, async () => {
    const interrupt = await confirmInterruption();
    if (interrupt === null) return;
    const code = byId('enroll-code');
    message('enroll-message', text.enrolling);
    try {
      const result = await api('enroll', {
        code: code.value,
        name: byId('child-name').value,
        interrupt,
        host_mcp_auto_approve: byId('enroll-host-mcp-auto').checked,
      });
      // Enrolling succeeds even when the setting could not be saved, so say both.
      const saveFailed = result.host_mcp_auto_approve_saved === false;
      message('enroll-message', saveFailed ? `${result.message} ${text.hostMcpAutoApproveEnrollSaveFailed}` : result.message);
      await statusRequest?.catch(() => {});
      await refreshStatus();
      // Enrolling again can change the host, so read the Host MCP setting and the settings revision back.
      await loadSettings().catch(() => {});
    } finally {
      code.value = '';
    }
  });
};
