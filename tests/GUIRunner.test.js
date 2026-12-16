/**
 * Test runner to execute test scripts based on entries of given json file.
 * Entries should follow this format:
 *     {
        "id": <number>,                  // an ID to correlate with the test report
        "type": "custom",                // test type is either "startup", "default", "custom" or "offline"
        "name": "<name>",                // A name for the test to correlate to logs and report
        "data": {                        // Only required for custom test type
            "targetList": "esp32s2",     // Which targets to install "esp32|esp32c6"
            "idfList": "v5.3.2",         // Which IDF version to install "v5.4|v.5.3.2"
            "installFolder": "<folder>", // Folder name to install idf (inside USER folder)
            "idfMirror": "github",       // Mirror to download IDF "github" or "gitmirror"
            "toolsMirror": "github",     // Mirror to download tools "github", "dl_com" or "dl_cn"
            "pypiMirror": "pypi_org",    // Mirror to download python packages "pypi_org", "pypi_aliyun", "pypi_tsinghua", "pypi_ustc"
        }
        "deleteAfterTest": true          // Whether to remove IDF installation folder and IDF tools folder after test
        "testProxyMode": "block"         // If the test run with local proxy to log or block internet access during test : "block", "block-list", "log", false
        "proxyBlockList": []             // List of domains to block when testProxyMode is set to "block-list"

 */

import logger from "./classes/logger.class.js";
import fs from "fs";
import path from "path";
import os from "os";
import { describe } from "mocha";
import { runGUIStartupTest } from "./scripts/GUIStartup.test.js";
import { runGUISimplifiedInstallTest } from "./scripts/GUISimplifiedInstall.test.js";
import { runGUICustomInstallTest } from "./scripts/GUICustomInstall.test.js";
import { runInstallVerification } from "./scripts/installationVerification.test.js";
import { runGUIAfterInstallTest } from "./scripts/GUIAfterInstall.test.js";
import { runGUIOfflineInstallTest } from "./scripts/GUIOfflineInstall.test.js";
import { runGUIVersionManagementTest } from "./scripts/GUIVersionManagement.test.js";
import { runGUIPrerequisitesTest } from "./scripts/GUIPrerequisite.test.js";
import { runGUIPythonCheckTest } from "./scripts/GUIPythonCheck.test.js";
import { runGUIIncompleteInstallationsTest } from "./scripts/GUIIncompleteInstallations.test.js";
import { runCleanUp } from "./scripts/cleanUpRunner.test.js";
import {
  IDFDefaultVersion,
  pathToEIMGUI,
  EIMGUIVersion,
  INSTALLFOLDER,
  TOOLSFOLDER,
  prerequisites,
  resolveIdfToken,
} from "./config.js";
logger.debug(`Filename Env variable: ${process.env.JSON_FILENAME}`);
logger.debug(`Execution folder: ${import.meta.dirname}`);

// Read the test script file from the suites folder
const jsonFilePath = path.join(
  import.meta.dirname,
  "suites",
  `${process.env.JSON_FILENAME}.json`
);
const testScript = JSON.parse(fs.readFileSync(jsonFilePath, "utf-8"));
logger.info(`Running test script: ${jsonFilePath}`);

// Replace the leading drive letter of a Windows path so verification/cleanup
// can target the same location EIM installed to. Returns the input unchanged
// on non-Windows or when the path has no drive letter to swap.
function swapWindowsDrive(p, newDrive) {
  if (os.platform() !== "win32" || !p || !newDrive) return p;
  const drive = newDrive.replace(/:?$/, ":");
  return p.replace(/^[A-Za-z]:/, drive);
}

// Run the tests
testRun(testScript);


function testRun(script) {
  // Test Runs
  script.forEach((test) => {
    if (test.type === "startup") {
      //routine for startup test

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(60000);

        runGUIStartupTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          eimVersion: EIMGUIVersion,
        });
      });
    } else if (test.type === "prerequisites") {
      //routine for prerequisites test

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(60000);

        runGUIPrerequisitesTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          prerequisites,
        });
      });
    } else if (test.type === "pythoncheck") {
      //routine for python check test

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(100000);

        runGUIPythonCheckTest({ id: `${test.id}1`, pathToEIM: pathToEIMGUI });
      });
    } else if (test.type === "default") {
      //routine for default simplified installation

      //set the default values for the test
      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      // Optional Windows-only per-install drive override (e.g. "D:"). When set,
      // the simplified flow ticks the acknowledge box and picks this drive in
      // the n-select; the install lands on the drive-swapped path, so
      // verification and cleanup have to look there too.
      const drive = test.data?.drive ?? null;
      const installFolder = drive
        ? swapWindowsDrive(INSTALLFOLDER, drive)
        : INSTALLFOLDER;
      const toolsFolder = drive ? swapWindowsDrive(TOOLSFOLDER, drive) : TOOLSFOLDER;

      describe(`Test${test.id}- ${test.name} |`, function () {
        runGUISimplifiedInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          testProxyMode,
          proxyBlockList,
          drive,
          installFolder,
        });

        runGUIAfterInstallTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMGUI,
          idfList: [IDFDefaultVersion],
        });

        runInstallVerification({
          id: `${test.id}3`,
          installFolder,
          idfList: [IDFDefaultVersion],
          toolsFolder,
          espIdfJsonPath: path.join(TOOLSFOLDER, "tools"),
        });

        runCleanUp({
          id: `${test.id}4`,
          installFolder,
          toolsFolder,
          deleteAfterTest,
        });
      });
    } else if (test.type === "custom") {
      //routine for expert install with custom settings

      //set the default values for the test
      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data.targetList
        ? test.data.targetList.split("|")
        : ["All"];

      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      const toolsMirror = test.data.toolsMirror || "github";

      const idfMirror = test.data.idfMirror || "github";

      const pypiMirror = test.data.pypiMirror || "pypi_org";

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      describe(`Test${test.id}- ${test.name} |`, function () {
        runGUICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          installFolder,
          targetList,
          idfVersionList: idfUpdatedList,
          toolsMirror,
          idfMirror,
          pypiMirror,
          testProxyMode,
          proxyBlockList,
        });

        runGUIAfterInstallTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMGUI,
          idfList: idfUpdatedList,
        });

        runInstallVerification({
          id: `${test.id}3`,
          installFolder,
          idfList: idfUpdatedList,
          targetList,
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}4`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "version-management") {
      //routine for version management tests

      //set the default values for the test
      const idfVersionList = test.data.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;
      const deleteAfterTest = test.deleteAfterTest ?? true;

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(60000);

        runGUIVersionManagementTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          idfList: idfUpdatedList,
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}4`,
          installFolder,
          deleteAfterTest,
        });

        runCleanUp({
          id: `${test.id}5`,
          installFolder: INSTALLFOLDER,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "offline") {
      //routine for offline installation test

      //set the default values for the test
      let installFolder = test.data.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const deleteAfterTest = test.deleteAfterTest ?? true;
      const testProxyMode = test.testProxyMode ?? "block";
      const proxyBlockList = test.proxyBlockList ?? [];

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runGUIOfflineInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          offlineIDFVersion: IDFDefaultVersion,
          testProxyMode,
          proxyBlockList,
        });

        runGUIAfterInstallTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMGUI,
          idfList: [IDFDefaultVersion],
        });

        runInstallVerification({
          id: `${test.id}3`,
          installFolder,
          idfList: [IDFDefaultVersion],
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}4`,
          installFolder,
          toolsFolder: TOOLSFOLDER,
          deleteAfterTest,
        });
      });
    } else if (test.type === "incomplete-installations") {
      // GUI tests for the incomplete-installation detection modal.
      // Requires at least one finished IDF installation to be present so the
      // suite can inject non-finished statuses and exercise the modal UI.
      // The suite installs one IDF via the GUI expert flow into the suite's
      // `installFolder` (so the run is self-contained and does not depend on
      // any prior suite having left an installation behind), then injects a
      // non-finished status into eim_idf.json before exercising the modal.

      const deleteAfterTest = test.deleteAfterTest ?? true;

      let installFolder = test.data?.installFolder
        ? path.join(os.homedir(), test.data.installFolder)
        : INSTALLFOLDER;

      const targetList = test.data?.targetList
        ? test.data.targetList.split("|")
        : ["All"];

      const idfVersionList = test.data?.idfList
        ? test.data.idfList.split("|")
        : [IDFDefaultVersion];

      const idfUpdatedList = idfVersionList.map((idf) => resolveIdfToken(idf));

      const toolsMirror = test.data?.toolsMirror || "github";
      const idfMirror = test.data?.idfMirror || "github";
      const pypiMirror = test.data?.pypiMirror || "pypi_org";
      const testProxyMode = test.testProxyMode ?? false;
      const proxyBlockList = test.proxyBlockList ?? [];

      describe(`Test${test.id}- ${test.name} |`, function () {
        this.timeout(6000000);

        runGUICustomInstallTest({
          id: `${test.id}1`,
          pathToEIM: pathToEIMGUI,
          installFolder,
          targetList,
          idfVersionList: idfUpdatedList,
          toolsMirror,
          idfMirror,
          pypiMirror,
          testProxyMode,
          proxyBlockList,
        });

        runGUIIncompleteInstallationsTest({
          id: `${test.id}2`,
          pathToEIM: pathToEIMGUI,
          idfList: idfUpdatedList,
          toolsFolder: TOOLSFOLDER,
        });

        runCleanUp({
          id: `${test.id}3`,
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
