import { expect } from "chai";
import { describe, it, before, after, afterEach } from "mocha";
import { By, Key, until } from "selenium-webdriver";
import GUITestRunner from "../classes/GUITestRunner.class.js";
import TestProxy from "../classes/TestProxy.class.js";
import logger from "../classes/logger.class.js";
import { tGui, matchable } from "../helpers/i18n.js";
import os from "os";

// This function executes the simplified installation functionality of the EIM GUI.
// When `drive` is provided (Windows only), the test exercises the per-install
// drive override — the user ticks the "install on a different drive" checkbox,
// picks `drive` (e.g. "D:\") in the naive-ui select, and the verification step
// is later asked to look for the install at the drive-swapped path.
export function runGUISimplifiedInstallTest({
  id = 0,
  pathToEIM,
  testProxyMode = false,
  proxyBlockList = [],
  drive = null,
  installFolder = null,
}) {
  describe("1- Run simplified mode", () => {
    let eimRunner = null;
    let simplifiedInstallFailed = false;
    let proxy = null;

    // The setup function should start the proxy server if enabled and start the EIM application GUI
    before(async function () {
      this.timeout(60000);
      eimRunner = new GUITestRunner(pathToEIM);
      if (testProxyMode) {
        try {
          proxy = new TestProxy({
            mode: testProxyMode,
            blockedDomains: proxyBlockList,
          });
          await proxy.start();
        } catch (error) {
          logger.info("Error to start proxy server");
          logger.debug(`Error: ${error}`);
        }
      }
      try {
        await eimRunner.start();
      } catch (err) {
        logger.info("Error starting EIM application");
        throw err;
      }
    });

    // The beforeEach function should skip the next tests if the previous test failed
    beforeEach(async function () {
      if (simplifiedInstallFailed) {
        logger.info("Test failed, skipping next tests");
        this.skip();
      }
    });

    // The afterEach function should log the EIM application GUI screenshot on failure
    afterEach(async function () {
      if (this.currentTest.state === "failed" && eimRunner?.driver) {
        await eimRunner.takeScreenshot(`${id} ${this.currentTest.title}.png`);
        logger.info(`Screenshot saved as ${id} ${this.currentTest.title}.png`);
      }
      if (this.currentTest.state === "failed") simplifiedInstallFailed = true;
    });

    // The tear down function should stop the EIM application GUI and proxy server if enabled
    after(async function () {
      this.timeout(5000);
      try {
        await eimRunner.stop();
      } catch (error) {
        logger.info("Error to close EIM application");
      }
      if (testProxyMode) {
        try {
          await proxy.stop();
        } catch (error) {
          logger.info("Error stopping proxy server");
          logger.info(`${error}`);
        }
      }
    });

    it("1- Should show welcome page", async function () {
      this.timeout(45000);
      // Wait for the header to be present
      await new Promise((resolve) => setTimeout(resolve, 10000));
      const header = await eimRunner.findByDataId("welcome-header", 25000);
      expect(header, "Expected welcome header").to.not.be.false;
      const text = await header.getText();
      expect(text, "Expected welcome text").to.equal(
        `${tGui("welcome.welcome")} ESP-IDF ${tGui("welcome.title")}`
      );
    });

    it("2- Should show installation options", async function () {
      this.timeout(10000);

      await eimRunner.clickByDataId("new-installation-button");
      await new Promise((resolve) => setTimeout(resolve, 2000));
      const header = await eimRunner.findByDataId("basic-installer-title");
      const text = await header.getText();
      expect(text, "Expected installation setup screen").to.equal(
        tGui("basicInstaller.title")
      );
      const simplified = await eimRunner.findByDataId("easy-mode-card");
      expect(simplified, "Expected option for simplified installation").to.not
        .be.false;
      expect(await simplified.getText()).to.include(
        tGui("basicInstaller.cards.easy.title")
      );
      expect(
        await simplified.isDisplayed(),
        "Expected option for simplified installation"
      ).to.be.true;
    });

    it("3- Should show installation summary", async function () {
      this.timeout(35000);

      await eimRunner.clickByDataId("easy-mode-button");
      await new Promise((resolve) => setTimeout(resolve, 25000));
      const header = await eimRunner.findByDataId("simple-setup-ready-title");
      expect(header, "Expected installation summary screen").to.not.be.false;
      const text = await header.getText();
      expect(text, "Expected installation summary screen").to.equal(
        tGui("simpleSetup.ready.title")
      );
      const startButton = await eimRunner.findByDataId(
        "start-simple-offline-button"
      );
      expect(startButton, "Expected button to start installation").to.not.be
        .false;
      expect(
        await startButton.isDisplayed(),
        "Expected start button to be displayed"
      ).to.be.true;
    });

    it("4- Should select drive for installation", async function () {
      // Drive override is Windows-only and only runs when the suite asks for it.
      if (!drive || os.platform() !== "win32") {
        this.skip();
      }
      this.timeout(20000);

      // Tick the "install on a different drive" acknowledge checkbox.
      const ackClicked = await eimRunner.clickByDataId("drive-change-checkbox");
      expect(ackClicked, "Expected drive change checkbox").to.be.true;

      // The drive picker (v-if=allowDriveChange) appears once the box is ticked.
      await new Promise((resolve) => setTimeout(resolve, 1500));
      const drivePicker = await eimRunner.findByDataId("drive-picker");
      expect(drivePicker, "Expected drive picker to appear").to.not.be.false;

      // Open the naive-ui n-select. naive-ui's n-select ignores a plain
      // `click()` (it listens for `mousedown` on the inner n-base-selection
      // and toggles the popup there), and synthetic mousedown events fired on
      // the outer n-select sometimes don't trigger the inner handler because
      // the listener is on a different element. The most reliable path is a
      // real WebElement `click()` which the browser dispatches as a full
      // mousedown+mouseup+click sequence through the focused element. If that
      // still doesn't open the popup, fall back to focusing + sending Enter
      // (the keyboard activation path).
      const selectTrigger = await eimRunner.findByDataId("drive-select");
      await selectTrigger.click();
      await new Promise((resolve) => setTimeout(resolve, 1500));

      // Verify the popup actually opened. naive-ui renders the popup in a
      // teleport at the document root, so we search the whole document
      // (not just the drive-picker subtree) for the v-binder-follower
      // wrapper. If the popup is not present, fall back to a keyboard
      // activation (focus + Enter) which naive-ui also supports.
      let popupOpen = true;
      try {
        await eimRunner.driver.wait(
          until.elementLocated(By.css(".v-binder-follower-content")),
          2000,
          "n-select popup did not open after WebElement click",
        );
      } catch (_) {
        popupOpen = false;
      }
      if (!popupOpen) {
        await eimRunner.driver.executeScript(
          "arguments[0].focus();",
          selectTrigger,
        );
        await selectTrigger.sendKeys(Key.ENTER);
        await new Promise((resolve) => setTimeout(resolve, 1500));
      }

      // The drive label is the same string as the value ("D:"). naive-ui
      // renders options in a teleported popup, so match them by text.
      const options = await eimRunner.findMultipleByClass(
        "n-base-select-option",
      );
      let optionClicked = false;
      for (const option of options || []) {
        if ((await option.getText()).trim() === drive) {
          await eimRunner.driver.executeScript("arguments[0].click();", option);
          optionClicked = true;
          break;
        }
      }
      expect(optionClicked, `Expected to select drive ${drive}`).to.be.true;

      // Sanity-check: the drive warning should now mention the picked drive.
      await new Promise((resolve) => setTimeout(resolve, 1000));
      const warningNode = await eimRunner.findByDataId("drive-warning");
      expect(warningNode, "Expected drive warning to be visible").to.not.be
        .false;
      const warningText = await warningNode.getText();
      expect(warningText).to.include(matchable("simpleSetup.drive.warning"));
      expect(
        warningText,
        `Expected drive warning to mention ${drive}`,
      ).to.include(drive);
    });

    it("5- Should install IDF using simplified setup", async function () {
      this.timeout(2730000);
      await eimRunner.clickByDataId("start-simple-offline-button");
      // The progress card is shown for all phases (download, decompress,
      // install) — any of them means the install has started.
      const installing = await eimRunner.findByDataId(
        "simple-setup-installing",
        60000
      );

      expect(installing, "Expected installation to start").to.not.be.false;
      expect(
        await installing.isDisplayed(),
        "Expected installation progress screen"
      ).to.be.true;

      const startTime = Date.now();
      while (Date.now() - startTime < 2700000) {
        if (await eimRunner.findByDataId("simple-setup-error", 1000)) {
          logger.debug("failed!!!!");
          break;
        }
        if (await eimRunner.findByDataId("simple-setup-complete", 1000)) {
          logger.debug("Completed!!!");
          break;
        }
        await new Promise((resolve) => setTimeout(resolve, 1000));
      }
      if (Date.now() - startTime >= 2700000) {
        logger.info("Installation timed out after 45 minutes");
      }
      const completed = await eimRunner.findByDataId(
        "simple-setup-complete-result"
      );
      expect(completed, "Expected installation to be completed").to.not.be
        .false;
      expect(await completed.getText()).to.include(
        tGui("simpleSetup.complete.title")
      );
      expect(
        await completed.isDisplayed(),
        "Expected 'Installation Complete' text displayed"
      ).to.be.true;
    });

    it("6- Should show installation complete summary", async function () {
      this.timeout(10000);
      const documentationButton = await eimRunner.findByDataId(
        "simple-documentation-button"
      );
      expect(documentationButton, "Expected button to show documentation").to
        .not.be.false;
      expect(
        await documentationButton.isDisplayed(),
        "Expected Expected button to show documentation to be displayed"
      ).to.be.true;
      const dashboardButton = await eimRunner.findByDataId(
        "simple-dashboard-button"
      );
      expect(dashboardButton, "Expected button to return to dashboard").to.not
        .be.false;
      expect(
        await dashboardButton.isDisplayed(),
        "Expected Expected button to return to dashboard to be displayed"
      ).to.be.true;
    });

    it("7- Should suggest a projects directory next to the installation", async function () {
      // The suggestion is only shown on Windows.
      if (!installFolder || os.platform() !== "win32") {
        this.skip();
      }
      this.timeout(10000);
      const nextSteps = await eimRunner.findByDataId("simple-setup-next-steps");
      expect(nextSteps, "Expected next steps to be shown").to.not.be.false;
      expect(
        await nextSteps.getText(),
        "Expected the projects directory to follow the install location"
      ).to.include(`cd -LiteralPath '${installFolder}\\projects'`);
    });
  });
}