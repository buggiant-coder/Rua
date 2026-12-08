import { describe, expect, it } from "vitest";
import en from "./en.json";
import ja from "./ja.json";
import ru from "./ru.json";
import zh from "./zh.json";

const locales = { en, ja, ru, zh };

// Every device-sync key rendered by Settings/DeviceSync/*.tsx (index,
// SyncPowerPolicySection, DeviceSyncStatusCard, SyncConflictReview,
// DeviceGroupWizard). Keep in sync with those files.
const requiredKeys = [
  "deviceSync.addDevice",
  "deviceSync.advancedSettings",
  "deviceSync.after",
  "deviceSync.agoHours",
  "deviceSync.agoMinutes",
  "deviceSync.agoSeconds",
  "deviceSync.allowBackgroundRuntime",
  "deviceSync.allowScheduledBackgroundSync",
  "deviceSync.applyFailureConflictCounts",
  "deviceSync.applyConflictCount",
  "deviceSync.applyFailedCount",
  "deviceSync.applyPendingCount",
  "deviceSync.applyQueue",
  "deviceSync.queue",
  "deviceSync.queueClear",
  "deviceSync.applyWaitingContentCount",
  "deviceSync.backgroundFlushGraceSecs",
  "deviceSync.backgroundRuntimeOff",
  "deviceSync.backgroundRuntimeOn",
  "deviceSync.balancedDetail",
  "deviceSync.before",
  "deviceSync.conflictLocalVersion",
  "deviceSync.conflictNext",
  "deviceSync.conflictPrevious",
  "deviceSync.conflictRemoteVersion",
  "deviceSync.conflictResolved",
  "deviceSync.conflictUnknownDevice",
  "deviceSync.conflicts",
  "deviceSync.conflictsEmpty",
  "deviceSync.conflictsHint",
  "deviceSync.conflictsLoading",
  "deviceSync.conflictsResolved",
  "deviceSync.continueMerge",
  "deviceSync.copied",
  "deviceSync.copy",
  "deviceSync.copyFailed",
  "deviceSync.createGroup",
  "deviceSync.credentialSaved",
  "deviceSync.cumulativeCycleCounts",
  "deviceSync.cycles",
  "deviceSync.cyclesFailed",
  "deviceSync.cyclesSummary",
  "deviceSync.cumulativeEventCounts",
  "deviceSync.cumulativeExchange",
  "deviceSync.currentMode",
  "deviceSync.detailsHide",
  "deviceSync.detailsShow",
  "deviceSync.device",
  "deviceSync.deviceCount",
  "deviceSync.deviceCountOne",
  "deviceSync.deviceGroup",
  "deviceSync.deviceGroupCreated",
  "deviceSync.diagnosticsSummary",
  "deviceSync.directRatio",
  "deviceSync.directSummary",
  "deviceSync.directRtt",
  "deviceSync.directTotalBytes",
  "deviceSync.disabledValue",
  "deviceSync.done",
  "deviceSync.effectiveFlushGrace",
  "deviceSync.effectiveInterval",
  "deviceSync.effectivePolicy",
  "deviceSync.enableFirst",
  "deviceSync.enableSync",
  "deviceSync.groupName",
  "deviceSync.groupActions",
  "deviceSync.groupNamePlaceholder",
  "deviceSync.groupPassword",
  "deviceSync.groupPasswordConfirm",
  "deviceSync.hidePassword",
  "deviceSync.hidePasswordLabel",
  "deviceSync.homeRelay",
  "deviceSync.hostProfile",
  "deviceSync.joinGroup",
  "deviceSync.keepAllLocal",
  "deviceSync.keepAllNewer",
  "deviceSync.keepThisVersion",
  "deviceSync.lastRoute",
  "deviceSync.lastSyncValue",
  "deviceSync.lastSync",
  "deviceSync.leaveConfirm",
  "deviceSync.leaveDeviceGroup",
  "deviceSync.leavePassword",
  "deviceSync.leavePasswordRequired",
  "deviceSync.leaveShort",
  "deviceSync.leaveTitle",
  "deviceSync.leaveWarning",
  "deviceSync.leftGroup",
  "deviceSync.mergeWarning",
  "deviceSync.noGroupHint",
  "deviceSync.noGroupTitle",
  "deviceSync.notMeasuredLower",
  "deviceSync.onboardingTitle",
  "deviceSync.opKind",
  "deviceSync.passwordLossWarning",
  "deviceSync.pairedInitializingSync",
  "deviceSync.pairingFinalizationFailed",
  "deviceSync.pairingFinalizationRetry",
  "deviceSync.pairingFinalizationRetryStarted",
  "deviceSync.passwordMismatch",
  "deviceSync.periodicIntervalSecs",
  "deviceSync.powerPolicyBalanced",
  "deviceSync.powerPolicyBalancedDesc",
  "deviceSync.powerPolicyCustom",
  "deviceSync.powerPolicyCustomDesc",
  "deviceSync.powerPolicyHint",
  "deviceSync.powerPolicyPowerSaver",
  "deviceSync.powerPolicyPowerSaverDesc",
  "deviceSync.powerPolicyRealtime",
  "deviceSync.powerPolicyRealtimeDesc",
  "deviceSync.powerPolicySaved",
  "deviceSync.powerPolicyTitle",
  "deviceSync.powerSaverDetail",
  "deviceSync.progressApplying",
  "deviceSync.progressApplyingCopy",
  "deviceSync.progressApplyingTitle",
  "deviceSync.progressDisabled",
  "deviceSync.progressDisabledCopy",
  "deviceSync.progressDisabledTitle",
  "deviceSync.progressIdentityMismatch",
  "deviceSync.progressIdentityMismatchCopy",
  "deviceSync.progressIdentityMismatchTitle",
  "deviceSync.progressLoading",
  "deviceSync.progressNeedsAttention",
  "deviceSync.progressNeedsAttentionCopy",
  "deviceSync.progressNeedsAttentionTitle",
  "deviceSync.progressNotPaired",
  "deviceSync.progressNotPairedCopy",
  "deviceSync.progressNotPairedTitle",
  "deviceSync.progressSyncing",
  "deviceSync.progressSyncingCopy",
  "deviceSync.progressSyncingTitle",
  "deviceSync.progressUpToDate",
  "deviceSync.progressUpToDateCopy",
  "deviceSync.progressUpToDateTitle",
  "deviceSync.progressWaitingContent",
  "deviceSync.progressWaitingContentCopy",
  "deviceSync.progressWaitingContentTitle",
  "deviceSync.progressWaitingDevice",
  "deviceSync.progressWaitingDeviceCopy",
  "deviceSync.progressWaitingDeviceTitle",
  "deviceSync.realtimeDetail",
  "deviceSync.realtimeDetailMobile",
  "deviceSync.relayNoPeers",
  "deviceSync.relayReady",
  "deviceSync.relayRtt",
  "deviceSync.resetAcknowledge",
  "deviceSync.resetComplete",
  "deviceSync.resetConfirm",
  "deviceSync.resetDeviceGroup",
  "deviceSync.resetDone",
  "deviceSync.resetGroupName",
  "deviceSync.resetNewGroupHint",
  "deviceSync.resetPassword",
  "deviceSync.resetPasswordConfirm",
  "deviceSync.resetPasswordNotStored",
  "deviceSync.resetShort",
  "deviceSync.resetTitle",
  "deviceSync.resetWarning",
  "deviceSync.retryFailedItems",
  "deviceSync.retryFailedSuccess",
  "deviceSync.revealPassword",
  "deviceSync.routeDirect",
  "deviceSync.routeMixed",
  "deviceSync.routeNotMeasured",
  "deviceSync.routeRelay",
  "deviceSync.saveCredentials",
  "deviceSync.showPassword",
  "deviceSync.savePowerPolicy",
  "deviceSync.scheduledSyncOff",
  "deviceSync.scheduledSyncOn",
  "deviceSync.startOnboarding",
  "deviceSync.stateApplying",
  "deviceSync.stateIdentityMismatch",
  "deviceSync.stateLoading",
  "deviceSync.stateNeedsAttention",
  "deviceSync.stateNotPaired",
  "deviceSync.stateSyncing",
  "deviceSync.stateUpToDate",
  "deviceSync.stateWaitingForDevice",
  "deviceSync.syncAndConflicts",
  "deviceSync.syncNow",
  "deviceSync.syncing",
  "deviceSync.target",
  "deviceSync.transfer",
  "deviceSync.transferSummary",
  "deviceSync.thisDevice",
  "deviceSync.time",
  "deviceSync.title",
  "devices.add_device",
  "devices.empty",
  "devices.enter_group_password",
  "devices.expires_in",
  "devices.generate_pin",
  "devices.lastSyncedAgo",
  "devices.merge_choose_on_peer",
  "devices.neverSynced",
  "devices.paired_success",
  "devices.pairing_expired",
  "devices.pairing_failed",
  "devices.pairing_finalizing",
  "devices.pin_expired",
  "devices.removeConfirm",
  "devices.removeDevice",
  "devices.removePassword",
  "devices.removePasswordRequired",
  "devices.removeRotated",
  "devices.removeShort",
  "devices.removeSuccess",
  "devices.removeTitle",
  "devices.renameDevice",
  "devices.renameSuccess",
  "devices.routeBytes",
  "devices.routeMeasuredNoRtt",
  "devices.routeNotMeasured",
  "devices.rttMs",
  "devices.show_pin_instruction",
  "devices.start_pairing",
  "devices.syncFailing",
  "devices.this_device",
  "devices.title",
] as const;

type LocaleMessages = typeof en;

function lookup(messages: LocaleMessages, key: string): unknown {
  const separator = key.indexOf(".");
  const namespace = key.slice(0, separator) as keyof LocaleMessages;
  const name = key.slice(separator + 1);
  const node = messages[namespace] as Record<string, unknown> | undefined;
  return node?.[name];
}

describe("device-sync translations", () => {
  it.each(Object.entries(locales))(
    "%s defines every device-sync label rendered by the settings page",
    (_locale, messages) => {
      for (const key of requiredKeys) {
        expect(lookup(messages as LocaleMessages, key), key).toBeTruthy();
      }
    },
  );

  it("keeps deviceSync and devices key sets identical across locales", () => {
    for (const [locale, messages] of Object.entries(locales)) {
      expect(Object.keys(messages.deviceSync).sort(), locale).toEqual(
        Object.keys(en.deviceSync).sort(),
      );
      expect(Object.keys(messages.devices).sort(), locale).toEqual(
        Object.keys(en.devices).sort(),
      );
    }
  });

  it("describes reset, leave, and removal by user consequence only", () => {
    for (const [locale, messages] of Object.entries(locales)) {
      const texts = [
        messages.deviceSync.resetWarning,
        messages.deviceSync.leaveWarning,
        messages.devices.removeRotated,
        messages.devices.removeConfirm,
        messages.devices.removePasswordRequired,
      ];
      for (const text of texts) {
        expect(text, locale).not.toMatch(/epoch|namespace|content key/i);
        expect(text, locale).not.toMatch(/エポック|名前空間|コンテンツキー/);
        expect(text, locale).not.toMatch(
          /эпох|пространств|ключ\w*\s+содержимого/i,
        );
      }
    }
  });

  it("keeps the canonical device-group wording", () => {
    expect(en.deviceSync.deviceGroup).toBe("Device group");
    expect(zh.deviceSync.deviceGroup).toBe("设备组");
    expect(zh.deviceSync.leftGroup).toContain("设备组");
    expect(zh.deviceSync.leaveTitle).toContain("设备组");
  });
});
