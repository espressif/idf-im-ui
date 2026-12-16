<template>
  <div class="prerequisites" data-id="prerequisites-check">
    <h1 class="title" data-id="prerequisites-title">{{ t('prerequisitiesCheck.title') }}</h1>
    <p class="description" data-id="prerequisites-description">{{ t('prerequisitiesCheck.description') }}</p>

    <div class="check-section" data-id="check-section">
      <n-card class="prerequisites-list" data-id="prerequisites-card">

        <div class="loading-overlay-wrapper">
          <n-spin :show="loading" :description="t('prerequisitiesCheck.status.checking')" data-id="prerequisites-spinner">
            <ul class="items-list" :class="{ 'overlay-active': loading }" data-id="prerequisites-items-list">
              <li v-for="p in display_prerequisities" :key="p.name"
                :class="{ 'item': true, 'missing': p.icon === '❌', 'installed': p.icon === '✔' }"
                :data-id="`prerequisite-item-${p.name}`">
                <span class="item-name" :data-id="`prerequisite-name-${p.name}`">{{ p.name }}</span>
                <span class="item-icon" :data-id="`prerequisite-icon-${p.name}`">{{ p.icon }}</span>
              </li>
            </ul>
            <n-progress type="line" color="#ff0000" rail-color="#ffgg00" :percentage="percentage" />
          </n-spin>
          <div class="overlay" data-id="prerequisites-overlay" :style="loading ? { display: 'block' } : { display: 'none' }"></div>
        </div>
      </n-card>
      <div v-if="did_the_check_run">
        <!-- Can't verify prerequisites (shell failed or other error) - show warning and skip button -->
        <div v-if="!can_verify" class="verification-failed-section" data-id="verification-failed-section">
          <p class="verification-failed-message">
            {{ shell_failed ? t('common.prerequisites.shellFailed') : t('common.prerequisites.verificationError') }}
          </p>
          <p class="hint">{{ t('common.prerequisites.verificationFailedHint') }}</p>
          <n-button @click="continueToNextStep" type="warning" :disabled="pythonBlocking"
            data-id="skip-prerequisites-button">
            {{ t('common.prerequisites.skipCheck') }}
          </n-button>
        </div>

        <!-- All prerequisites satisfied -->
        <div v-else-if="missing_prerequisities.length === 0">
          <n-button @click="continueToNextStep" type="primary" :disabled="pythonBlocking"
            data-id="prerequisites-continue-button">
            {{ t('prerequisitiesCheck.actions.continue') }}
          </n-button>
        </div>

        <!-- Some prerequisites missing - normal flow -->
        <div v-else>
          <p>{{ os === 'windows' ? t('prerequisitiesCheck.messages.windowsInstall') : t('prerequisitiesCheck.messages.manualInstall') }}</p>
          <div v-if="os === 'windows'" class="windows-install" data-id="windows-install-section">
            <n-button @click="install_prerequisites" type="warning" :loading="installing_prerequisities"
              data-id="install-prerequisites-button">
              {{ t('prerequisitiesCheck.actions.installMissing') }}
            </n-button>
          </div>
          <div v-else class="manual-install" data-id="manual-install-section">
            <p class="hint" data-id="manual-install-hint">{{ t('common.prerequisites.manualHint') }}</p>
            <p v-if="os === 'macos'" class="hint" data-id="macos-hint">{{ t('common.prerequisites.macosHint', {list: missing_prerequisities.join(' ')}) }}</p>
            <p v-if="os === 'linux'" class="hint" data-id="linux-hint">{{ t('common.prerequisites.linuxHint', {list: missing_prerequisities.join(' ')}) }}</p>
          </div>
        </div>
      </div>
      <div v-if="missing_prerequisities.length > 0 || !did_the_check_run">
        <n-button @click="check_prerequisites(true)" type="primary" :loading="loading" data-id="check-prerequisites-button">
          {{ loading ? t('prerequisitiesCheck.status.checkingButton') : t('prerequisitiesCheck.actions.checkPrerequisites') }}
        </n-button>
      </div>

      <PythonExecutableSelect
        :initially-expanded="wizardStore.pythonSectionExpanded"
        @update:blocking="pythonBlocking = $event" />
    </div>
  </div>
</template>

<script>
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useI18n } from 'vue-i18n';
import { NButton, NSpin, NProgress, NCard } from 'naive-ui' // Added NCard here
import { useAppStore, useMirrorsStore, useWizardStore } from '../../store'
import PythonExecutableSelect from './PythonExecutableSelect.vue'

export default {
  name: 'PrerequisitiesCheck',
  props: {
    nextstep: Function
  },
  components: { NButton, NSpin, NProgress, NCard, PythonExecutableSelect }, // Added NCard here
  setup() {
    const { t } = useI18n()
    return { t }
  },
  data: () => ({
    loading: false,
    installing_prerequisities: false,
    did_the_check_run: false,
    all_prerequisities: [],
    missing_prerequisities: [],
    display_prerequisities: [],
    can_verify: true,
    shell_failed: false,
    os: undefined,
    appStore: useAppStore(),
    mirrorsStore: useMirrorsStore(),
    wizardStore: useWizardStore(),
    autoAdvanceAllowed: true,
    pythonBlocking: false,
    unlistenInstallComplete: null
  }),
  watch: {
    missing_prerequisities(newValue) {
      // Auto-navigate when all prerequisites pass AND we were able to verify
      // Don't auto-navigate if we couldn't verify (shell failed or other error)
      if (this.did_the_check_run && newValue.length === 0 && !this.loading && this.nextstep
        && this.can_verify && this.autoAdvanceAllowed && !this.pythonBlocking) {
        this.nextstep();
      }
    }
  },
  methods: {
    continueToNextStep() {
      this.wizardStore.stayOnPrerequisites = false;
      this.wizardStore.pythonSectionExpanded = false;
      this.nextstep();
    },
    get_prerequisities_list: async function () {
      this.all_prerequisities = await invoke("get_prerequisites", {});
      this.display_prerequisities = this.all_prerequisities.map(p => ({
        name: p,
        icon: '❓',
      }));
      return false;
    },
    check_prerequisites: async function (force) {
      this.loading = true;
      await this.get_prerequisities_list();
      await this.appStore.checkPrerequisites(force);
      let prerequisitesStatus = this.appStore.prerequisitesStatus;
      console.log("Current prerequisites status from store:", prerequisitesStatus);
      this.missing_prerequisities = prerequisitesStatus.missing || [];
      this.can_verify = prerequisitesStatus.canVerify !== false;
      this.shell_failed = prerequisitesStatus.shellFailed || false;
      this.did_the_check_run = this.appStore.prerequisitesLastChecked !== null;
      this.loading = false;

      // When we can't verify, show question marks
      if (!this.can_verify) {
        this.display_prerequisities = this.display_prerequisities.map(p => ({
          name: p.name,
          icon: '❓',
        }));
      } else {
        this.display_prerequisities = this.display_prerequisities.map(p => ({
          name: p.name,
          icon: this.missing_prerequisities.includes(p.name) ? '❌' : '✔',
        }));
      }
      return false;
    },
    install_prerequisites: async function () {
      this.installing_prerequisities = true;
      await invoke("install_prerequisites", {});
      return false;
    },
    get_os: async function () {
      this.os = await this.appStore.getOs();
      return false;
    },
  },
  computed: {
    percentage() {
      return Math.ceil(this.all_prerequisities.length === 0 ? 0 : ((this.all_prerequisities.length - this.missing_prerequisities.length) / this.all_prerequisities.length) * 100);
    }
  },
  async mounted() {
    // Listen for installation completion event
    this.unlistenInstallComplete = await listen('prerequisites-install-complete', async (event) => {
      this.installing_prerequisities = false;
      // Recheck prerequisites after installation completes
      await this.check_prerequisites();
    });

    this.autoAdvanceAllowed = !this.wizardStore.stayOnPrerequisites && !this.wizardStore.pythonSectionExpanded;
    await this.get_os();
    await this.check_prerequisites();

    this.mirrorsStore.bootstrapMirrorsBackground();
  },
  unmounted() {
    if (this.unlistenInstallComplete) {
      this.unlistenInstallComplete();
    }
  }
}
</script>

<style scoped>
.prerequisites {
  padding: 2rem;
  padding-top: 0px;
  max-width: 1200px;
  margin: 0 auto;
  align-items: center;
  justify-content: center;
  text-align: center;
}

.title {
  font-family: 'Trueno-bold';
  font-size: 1.8rem;
  color: #374151;
  margin-bottom: 0.5rem;
}

.description {
  color: #6b7280;
  margin-bottom: 2rem;
}

.check-section {
  display: flex;
  flex-direction: column;
  gap: 2rem;
}

.prerequisites-list {
  border: none;
  background: white;
  position: relative; /* Added for positioning the overlay */
}

.card-header {
  display: flex;
  justify-content: center;
  align-items: center;
}

.header-title {
  font-size: 1.2rem;
  font-weight: 500;
}

.items-list {
  list-style: none;
  padding: 0;
  margin: 0;
  position: relative; /* Added for positioning the overlay */
  z-index: 1; /* Ensure list content is below overlay */
}

.item {
  display: flex;
  margin-bottom: 5px;
  align-items: center;
  padding: 0.75rem;
  border-bottom: 1px solid #e5e7eb;
  text-align: center;
}

.item:last-child {
  border-bottom: none;
}

.item-icon {
  margin-left: 1rem;
  font-size: 1.2rem;
  border: 1px solid #6da4d0;
  border-radius: 50%;
  width: 1.8rem;
  text-align: center;
  color: #6da4d0;
}

.item-name {
  flex-grow: 5;
  color: #374151;
}

.missing {
  background-color: #feeaea;
}

.installed {
  background-color: #fafafa;
}

.results-section {
  margin-top: 2rem;
}

.missing-items {
  display: flex;
  flex-direction: column;
  gap: 1rem;
}

.missing-list {
  list-style: disc;
  padding-left: 1.5rem;
  color: #e7352c;
}

.hint {
  color: #6b7280;
  margin-bottom: 0.5rem;
}

.n-progress {
  width: 50%;
  margin: auto;
  margin-top: 2rem;
}

/* Enhanced spinner styles */
:deep(.n-spin-container) {
  position: relative;
  padding: 2rem;
}

:deep(.n-spin) {
  transform: scale(1.5);
  position: absolute; /* Position the spinner over the overlay */
  top: 50%;
  left: 50%;
  transform: translate(-50%, -50%);
  z-index: 3; /* Ensure spinner is above the overlay */
}

:deep(.n-spin .n-spin-body) {
  color: var(--espressif-red-color);
}

:deep(.n-spin-description) {
  font-size: 1.1rem;
  color: #374151;
  margin-top: 1rem;
}

/* New styles for the overlay */
.loading-overlay-wrapper {
  position: relative; /* Container for the list and overlay */
}

.overlay {
  position: absolute;
  top: 0;
  left: 0;
  width: 100%;
  height: 100%;
  background-color: rgba(123, 80, 80, 0.7); /* Dark overlay with some transparency */
  z-index: 20; /* Ensure overlay is above the list items but below the spinner */
  border-radius: inherit; /* Inherit border-radius from n-card if any */
}

/* When overlay is active, make list items less interactive */
.items-list.overlay-active {
  pointer-events: none;
}

/* Verification failed warning styles */
.verification-failed-section {
  background-color: #fff3cd;
  border: 1px solid #ffc107;
  border-radius: 8px;
  padding: 1.5rem;
  margin-top: 1rem;
}

.verification-failed-message {
  color: #856404;
  font-weight: 500;
  margin-bottom: 0.5rem;
}

.verification-failed-section .hint {
  color: #856404;
  margin-bottom: 1rem;
}
</style>
