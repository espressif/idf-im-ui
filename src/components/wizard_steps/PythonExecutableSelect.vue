<template>
  <div class="advanced-section" data-id="python-executable-section">
    <div class="option-row">
      <n-checkbox v-model:checked="enabled" @update:checked="onToggle" data-id="python-executable-checkbox">
        {{ t('pythonExecutableSelect.enableLabel') }}
      </n-checkbox>
      <p class="option-warning" v-if="enabled" data-id="python-executable-warning">
        {{ t('pythonExecutableSelect.warning') }}
      </p>
    </div>

    <div v-if="enabled" class="python-executable-fields">
      <n-input-group>
        <n-input v-model:value="path" :placeholder="placeholder" class="path-field"
          @update:value="onPathEdited" data-id="python-executable-input" />
        <n-button @click="browse" type="info" data-id="python-executable-browse-button">
          {{ t('pythonExecutableSelect.browseButton') }}
        </n-button>
        <n-button @click="verify" type="primary" :loading="verifying" :disabled="!path"
          data-id="python-executable-verify-button">
          {{ t('pythonExecutableSelect.verifyButton') }}
        </n-button>
      </n-input-group>
      <p class="option-hint">{{ t('pythonExecutableSelect.hint') }}</p>
      <p v-if="pathError" class="error-message" data-id="python-executable-error">{{ pathError }}</p>
      <CheckResultsList :items="checkResults" data-id="python-executable-results" />
      <p v-if="verified" class="success-message" data-id="python-executable-success">
        {{ t('pythonExecutableSelect.verified', { path }) }}
      </p>
    </div>
  </div>
</template>

<script>
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { NButton, NCheckbox, NInput, NInputGroup } from "naive-ui";
import { useI18n } from "vue-i18n";
import { useAppStore } from "../../store";
import CheckResultsList from "../CheckResultsList.vue";

export default {
  name: "PythonExecutableSelect",
  props: {
    initiallyExpanded: { type: Boolean, default: false },
  },
  emits: ["update:blocking"],
  components: { NButton, NCheckbox, NInput, NInputGroup, CheckResultsList },
  setup() {
    const { t } = useI18n();
    return { t };
  },
  data: () => ({
    enabled: false,
    path: "",
    pathError: "",
    checkResults: [],
    verified: false,
    verifying: false,
    os: undefined,
    appStore: useAppStore(),
  }),
  computed: {
    blocking() {
      return this.enabled && !this.verified;
    },
    placeholder() {
      return this.os === "windows"
        ? "C:\\Users\\<user>\\AppData\\Local\\Programs\\Python\\Python312\\python.exe"
        : "/opt/homebrew/bin/python3.12";
    },
  },
  watch: {
    blocking: {
      immediate: true,
      handler(value) {
        this.$emit("update:blocking", value);
      },
    },
  },
  methods: {
    resetResults() {
      this.pathError = "";
      this.checkResults = [];
      this.verified = false;
    },
    onPathEdited() {
      this.resetResults();
    },
    async onToggle(checked) {
      this.resetResults();
      if (!checked) {
        await invoke("set_python_executable", { path: null });
      }
    },
    async browse() {
      const selected = await open({
        directory: false,
        multiple: false,
        filters: this.os === "windows" ? [{ name: "Python", extensions: ["exe"] }] : [],
      });
      if (selected) {
        this.path = selected;
        this.resetResults();
      }
    },
    async verify() {
      this.resetResults();
      this.verifying = true;
      try {
        const absolute = await invoke("set_python_executable", { path: this.path });
        this.path = absolute;
        const results = await invoke("python_sanity_check", { python: absolute });
        this.checkResults = results || [];
        this.verified = this.checkResults.length > 0 && this.checkResults.every((r) => r.passed);
      } catch (error) {
        this.pathError = String(error);
      } finally {
        this.verifying = false;
      }
    },
  },
  async mounted() {
    this.os = ((await this.appStore.getOs()) || "").toLowerCase();
    const stored = await invoke("get_python_executable");
    if (stored) {
      this.enabled = true;
      this.path = stored;
      await this.verify();
    } else if (this.initiallyExpanded) {
      this.enabled = true;
    }
  },
};
</script>

<style scoped>
.advanced-section {
  display: flex;
  flex-direction: column;
  gap: 1rem;
  border-top: 1px solid #e5e7eb;
  padding-top: 1.25rem;
  text-align: left;
}

.option-row {
  display: flex;
  flex-direction: column;
  gap: 0.4rem;
}

.option-warning {
  font-size: 0.8rem;
  color: #92400e;
  background: #fffbeb;
  border-left: 4px solid #f59e0b;
  padding: 8px 12px;
  border-radius: 4px;
  margin: 0;
}

.python-executable-fields {
  display: flex;
  flex-direction: column;
  gap: 0.5rem;
  padding-left: 1.75rem;
}

.path-field {
  font-family: monospace;
}

.option-hint {
  font-size: 0.8rem;
  color: #6b7280;
  margin: 0;
}

.error-message {
  color: #e7352c;
  font-size: 0.875rem;
  margin: 0;
}

.success-message {
  color: #16a34a;
  font-size: 0.875rem;
  margin: 0;
}
</style>
