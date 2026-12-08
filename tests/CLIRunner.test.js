/**
 * Test runner to execute test scripts based on entries of given json file.
 * Entries should follow this format:
 *     {
        "id": <number>,                 // an ID to correlate with the test report
        "type": "custom",               // test type is either "prerequisites", "arguments", "default", "custom", "deactivation" or "offline"
        "name": "<name>",               // A name for the test to correlate to logs and report
        "data": {                       // Only required for custom test type
            "targetList": "esp32s2",    // Which targets to install "esp32|esp32c6"
            "idfList": "v5.3.2",        // Which IDF version to install "v5.4|v.5.3.2"
            "installFolder": "<folder>" // Folder name to install idf (inside USER folder)
            "idfMirror": "github",      // Mirror to download IDF "github" or "gitmirror"
            "toolsMirror": "github",    // Mirror to download tools "github", "dl_com" or "dl_cn"
            "pypiMirror": "pypi_org",   // Mirror to download python packages "pypi_org", "pypi_aliyun", "pypi_tsinghua", "pypi_ustc"
            "recursive": false,         // Whether to prevent downloading submodules (set to true if omitted)
            "nonInteractive": false     // Whether to prevent running in non-interactive mode (set to true if omitted)
        },
        "deleteAfterTest": true         // Whether to remove IDF installation folder and IDF tools folder after test
        "testProxyMode": "block"        // If the test run with local proxy to log or block internet access during test : "block", "block-list", "log", false
        "proxyBlockList": []            // List of domains to block when testProxyMode is set to "block-list"


 */

import { describe, before } from "mocha";
import { runCLIPrerequisitesTest } from "./scripts/CLIPrerequisites.test.js";
import { runCLIArgumentsTest } from "./scripts/CLIArguments.test.js";
import { runCLIWizardInstallTest } from "./scripts/CLIWizardInstall.test.js";
import { runCLICustomInstallTest } from "./scripts/CLICustomInstall.test.js";
import { runInstallVerification } from "./scripts/installationVerification.test.js";
import { runVersionManagementTest } from "./scripts/CLIVersionManagement.test.js";
import { runCLIPythonCheckTest } from "./scripts/CLIPythonCheck.test.js";
import { runCleanUp } from "./scripts/cleanUpRunner.test.js";
import { runCLIClonedIDFRepo } from "./scripts/CLICloneIDFRepo.test.js";
import { runCLIDeactivationTest } from "./scripts/CLIDeactivation.test.js";
import { runListToolsTest } from "./scripts/CLIListTools.test.js";
import { runListFeaturesTest } from "./scripts/CLIListFeatures.test.js";
import { runInstallationStatusTest } from "./scripts/CLIInstallationStatus.test.js";
import { runCLINamedVersionInstallTest } from "./scripts/CLINamedVersionInstall.test.js";
import logger from "./classes/logger.class.js";
import { getOfflineArchiveFilename } from "./helper.js";
import {
  IDFMIRRORS,
  TOOLSMIRRORS,
  PYPIMIRRORS,
  IDFDefaultVersion,
  IDFWizardDefaultVersion,
  EIMCLIVersion,
  pathToEIMCLI,
  INSTALLFOLDER,
  TOOLSFOLDER,
  runInDebug,
  prerequisites,
  resolveIdfToken,
} from "./config.js";
import os from "os";
import path from "path";
import fs from "fs";

// Read the test script file from the suites folder
const jsonFilePath = path.join(
  import.meta.dirname,
  "suites",
  `${process.env.JSON_FILENAME}.json`
);
const testScript = JSON.parse(fs.readFileSync(jsonFilePath, "utf-8"));
logger.info(`Running test script: ${jsonFilePath}`);

// Run the tests
testRun(testScript);

function testRun(jsonScript) {
  // Test Runs
  jsonScript.forEach((test) => {
    if (test.type === "prerequisites") {
      //routine for prerequisites tests

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(250000);

        runCLIPrerequisitesTest({ id: `${test.id}1`, pathToEIM: pathToEIMCLI, prerequisites });
      });

    } else if (test.type === "pythoncheck") {
      //routine for python check tests

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(100000);

        runCLIPythonCheckTest({ id: `${test.id}1`, pathToEIM: pathToEIMCLI});
      });
    } else if (test.type === "arguments") {
      //routine for arguments tests

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(500000);

        runCLIArgumentsTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          eimVersion: EIMCLIVersion,
        });
      });
    } else if (test.type === "default") {
      //routine for default installation tests

      //set the default values for the test
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLIWizardInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          testProxyMode,
          proxyBlockList,
        });

        runInstallVerification({
          id: `${test.id}2`,
          installFolder: INSTALLFOLDER,
          // The wizard test accepts the pre-selected version (first one offered),
          // which may be a pre-release.
          idfList: [IDFWizardDefaultVersion],
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder: INSTALLFOLDER,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "custom") {
      //routine for custom installation tests

      //set the default values for the test

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      // set the arguments for unattended test
      let installArgs = [];

      runInDebug && installArgs.push("-vvv");

      test.data.installFolder && installArgs.push(`-p ${installFolder}`);

      test.data.targetList && installArgs.push(`-t ${targetList.join(",")}`);

      test.data.idfList && installArgs.push(`-i ${idfUpdatedList.join(",")}`);

      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`
        );

      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${
            IDFMIRRORS[test.data.idfMirror] || "https://github.com"
          }`
        );

      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${
            PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"
          }`
        );

      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);

      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);


      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          testProxyMode,
          proxyBlockList,
        });

        runInstallVerification({
          id: `${test.id}2`,
          installFolder,
          idfList: idfUpdatedList,
          targetList,
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "version-management") {
      //routine for version management tests

      //set the default values for the test
      const deleteAfterTest = test.deleteAfterTest ?? true;

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;


      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(60000);

        runVersionManagementTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          idfList: idfUpdatedList,
          installFolder,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "deactivation") {
      //routine for deactivation script lifecycle tests. Mirrors the
      //shape of the "custom" type: builds CLI args from `data`, then
      //runs the deactivation scenario. The scenario does the install,
      //verifies the deactivate script, sources activate+deactivate,
      //and finally `eim remove`s the version. The runner then runs
      //the standard clean-up to delete the install folder.

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      const installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installArgs = [];
      runInDebug && installArgs.push("-vvv");
      test.data.installFolder && installArgs.push(`-p ${installFolder}`);
      test.data.targetList && installArgs.push(`-t ${targetList.join(",")}`);
      test.data.idfList && installArgs.push(`-i ${idfUpdatedList.join(",")}`);
      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`
        );
      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${IDFMIRRORS[test.data.idfMirror] || "https://github.com"}`
        );
      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"}`
        );
      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);
      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLIDeactivationTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          idfVersion: idfUpdatedList[0],
          installFolder,
        });

        // The deactivation scenario ends with `eim remove` (step 4 of
        // runCLIDeactivationTest), which deletes the IDF entry from
        // eim_idf.json. runInstallVerification reads eim_idf.json and
        // expects the entry to still be there, so it can only run
        // BEFORE the deactivation lifecycle -- and the lifecycle
        // itself already verifies the install layout (script
        // existence, activation, deactivation, removal). Skipping the
        // standalone verification step avoids an unavoidable failure
        // for the deactivation test type.
        //
        // Clean up still runs: runCLIDeactivationTest already removed
        // the esp-idf subfolder via `eim remove`; CleanUp removes
        // the parent directory and the tools folder when
        // deleteAfterTest is true.
        runCleanUp({
          id: `${test.id}2`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "offline") {
      //routine for offline installation test

      //set the default values for the test
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? "block";
      const proxyBlockList = test.proxyBlockList ?? [];

      describe(`Test${test.id}- ${test.name} |`, async function () {
        this.timeout(6000000);

        // Skip the whole routine (install, verification, clean up) on platforms
        // for which no offline archive is published, e.g. macOS x64.
        before(async function () {
          if (!(await getOfflineArchiveFilename(IDFDefaultVersion))) {
            logger.info(
              `No offline archive for ${IDFDefaultVersion} on this platform, skipping offline test`,
            );
            this.skip();
          }
        });

        runCLICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          offlineIDFVersion: IDFDefaultVersion,
          testProxyMode,
          proxyBlockList,
        });

        runInstallVerification({
          id: `${test.id}2`,
          installFolder: INSTALLFOLDER,
          idfList: [IDFDefaultVersion],
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder: INSTALLFOLDER,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "existing-git-clone") {
      const gitRepoUrl = test.data.gitRepoUrl ?? "https://github.com/espressif/esp-idf.git";
      const gitRepoBranch = test.data.gitRepoBranch
        ? resolveIdfToken(test.data.gitRepoBranch)
        : IDFDefaultVersion;
      const installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;
      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      const installArgs = [];
      runInDebug && installArgs.push("-vvv");
      installArgs.push(
        os.platform() === "win32" ? `-p "${installFolder}"` : `-p ${installFolder}`
      );

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLIClonedIDFRepo({
          id: `${test.id}1`,
          path: installFolder,
          gitRepoUrl,
          gitRepoBranch,
        });

        runCLICustomInstallTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          testProxyMode,
          proxyBlockList,
        });

        runInstallVerification({
          id: `${test.id}3`,
          installFolder,
          idfList: [gitRepoBranch],
          targetList,
          toolsFolder: TOOLSFOLDER,
          existingGitClone: true,
        });

        runCleanUp({
          id: `${test.id}4`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "list-tools") {
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installArgs = [];
      runInDebug && installArgs.push("-vvv");
      test.data.installFolder && installArgs.push(`-p ${installFolder}`);
      test.data.targetList && installArgs.push(`-t ${targetList.join(",")}`);
      test.data.idfList && installArgs.push(`-i ${idfUpdatedList.join(",")}`);
      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`
        );
      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${IDFMIRRORS[test.data.idfMirror] || "https://github.com"}`
        );
      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"}`
        );
      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);
      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          testProxyMode,
          proxyBlockList,
        });

        runListToolsTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMCLI,
          idfList: idfUpdatedList,
          installFolder,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "list-features") {
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installArgs = [];
      runInDebug && installArgs.push("-vvv");
      test.data.installFolder && installArgs.push(`-p ${installFolder}`);
      test.data.targetList && installArgs.push(`-t ${targetList.join(",")}`);
      test.data.idfList && installArgs.push(`-i ${idfUpdatedList.join(",")}`);
      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`
        );
      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${IDFMIRRORS[test.data.idfMirror] || "https://github.com"}`
        );
      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"}`
        );
      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);
      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          testProxyMode,
          proxyBlockList,
        });

        runListFeaturesTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMCLI,
          idfList: idfUpdatedList,
          installFolder,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "installation-status") {
      // Tests for eim_idf.json status tracking and interactive dialog status labels

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installArgs = [];
      runInDebug && installArgs.push("-vvv");
      test.data.installFolder && installArgs.push(`-p ${installFolder}`);
      test.data.targetList && installArgs.push(`-t ${targetList.join(",")}`);
      test.data.idfList && installArgs.push(`-i ${idfUpdatedList.join(",")}`);
      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`
        );
      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${IDFMIRRORS[test.data.idfMirror] || "https://github.com"}`
        );
      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"}`
        );
      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);
      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runCLICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          testProxyMode,
          proxyBlockList,
        });

        runInstallationStatusTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMCLI,
          idfList: idfUpdatedList,
          installFolder,
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}3`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "named-version-install") {
      // Regression test for installing an additional named IDF entry that
      // points at the same `--idf-path` as an already-installed IDF.
      // Before the fix, the CLI aborted with the "already installed"
      // short-circuit even when `--version-name` was provided. The new
      // branch must register a second `eim_idf.json` entry while the
      // path is reused as-is.

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      const installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["esp32"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      const namedVersion =
        test.data["version-name"] || test.data.versionName || "named-idf";

      let installArgs = [];
      runInDebug && installArgs.push("-vvv");
      test.data.installFolder &&
        installArgs.push(
          os.platform() === "win32"
            ? `-p "${installFolder}"`
            : `-p ${installFolder}`,
        );
      test.data.targetList &&
        installArgs.push(`-t ${targetList.join(",")}`);
      test.data.idfList &&
        installArgs.push(`-i ${idfUpdatedList.join(",")}`);
      test.data.toolsMirror &&
        installArgs.push(
          `-m ${TOOLSMIRRORS[test.data.toolsMirror] || "https://github.com"}`,
        );
      test.data.idfMirror &&
        installArgs.push(
          `--idf-mirror ${
            IDFMIRRORS[test.data.idfMirror] || "https://github.com"
          }`,
        );
      test.data.pypiMirror &&
        installArgs.push(
          `--pypi-mirror ${
            PYPIMIRRORS[test.data.pypiMirror] || "https://pypi.org/simple"
          }`,
        );
      test.data.recursive && installArgs.push(`-r ${test.data.recursive}`);
      test.data.nonInteractive &&
        installArgs.push(`-n ${test.data.nonInteractive}`);

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(7200000);

        runCLINamedVersionInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMCLI,
          args: installArgs,
          idfVersion: idfUpdatedList[0],
          installFolder,
          namedVersion,
          testProxyMode,
          proxyBlockList,
        });

        runCleanUp({
          id: `${test.id}2`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else {
      //log an error if the test type is unknown
      logger.error(`Unknown test type: ${test.type}`);
    }
  });
}
