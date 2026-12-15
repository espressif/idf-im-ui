import { expect } from "chai";
import { describe, it, before, after, beforeEach, afterEach } from "mocha";
import fs from "fs";
import os from "os";
import path from "path";
import CLITestRunner from "../classes/CLITestRunner.class.js";
import logger from "../classes/logger.class.js";

export function runCLIArgumentsTest({ id = 0, pathToEIM, eimVersion }) {
  describe(`${id}- Basic Arguments |`, function () {
    let testRunner = null;
    const isWin = os.platform() === "win32";

    beforeEach(function () {
      testRunner = new CLITestRunner();
    });

    afterEach(async function () {
      this.timeout(20000);
      if (this.currentTest.state === "failed") {
        logger.info(`Test failed: ${this.currentTest.title}`);
        logger.debug(`Terminal output on failure: >>\r ${testRunner.output}`);
      }
      try {
        await testRunner.stop();
      } catch (error) {
        logger.info("Error to clean up terminal after test");
        logger.info(` Error: ${error}`);
      }
      testRunner = null;
    });

    // Test to validate the EIM version number is correct
    it("1- should show correct version number", async function () {
      logger.info(`Starting test - show correct version`);
      if (isWin) {
        const versionCheck = await testRunner.runAndCapture(
          `& "${pathToEIM}" --do-not-track true -V`,
          "EIM_DONE_VERSION"
        );
        expect(
          versionCheck.output,
          `EIM showing incorrect version number, expected: ${eimVersion}, actual: ${versionCheck.output}`
        ).to.include(eimVersion);
        return;
      }
      await testRunner.start();
      testRunner.callEIM(pathToEIM, ["-V"]);
      const meetVersion = await testRunner.waitForOutput(eimVersion, 15000);
      expect(meetVersion, `EIM showing incorrect version number, expected: ${eimVersion}, actual: ${testRunner.output}`).to.be.true;
    });

    // Test to validate the EIM help options are correct
    // The test only checks for basic elements to validate that the help was printed. This can be improved by checking for specific options and their descriptions.
    it("2- should show help with --help argument", async function () {
      logger.info(`Starting test - show help`);
      if (isWin) {
        const helpCheck = await testRunner.runAndCapture(
          `& "${pathToEIM}" --do-not-track true --help`,
          "EIM_DONE_HELP"
        );
        expect(helpCheck.output, "EIM failed to print help options").to.include(
          "Options:"
        );
        expect(helpCheck.output, "EIM failed to print usage help").to.include(
          "Usage:"
        );
        return;
      }
      await testRunner.start();
      testRunner.callEIM(pathToEIM, ["--help"]);
      const printHelp = await testRunner.waitForOutput("Options:");
      expect(printHelp, "EIM failed to print help options").to.be.true;
      expect(testRunner.output, "EIM failed to print usage help").to.include(
        "Usage:"
      );
    });

    // Test to validate the EIM handles invalid arguments correctly
    it("3- should handle invalid arguments", async function () {
      logger.info(`Starting test - invalid argument`);
      if (isWin) {
        const invalidArgCheck = await testRunner.runAndCapture(
          `& "${pathToEIM}" --do-not-track true --KK`,
          "EIM_DONE_INVALID_ARG"
        );
        expect(
          invalidArgCheck.output,
          "Missing error when sending non-existing argument"
        ).to.include("unexpected argument");
        return;
      }
      await testRunner.start();
      testRunner.callEIM(pathToEIM, ["--KK"]);
      const wrongArgument = await testRunner.waitForOutput(
        "unexpected argument"
      );
      expect(wrongArgument, "Missing error when sending non-existing argument")
        .to.be.true;
    });

    it("4- should reject a --python-executable path that does not exist", async function () {
      logger.info(`Starting test - missing python executable`);
      const missingPython = path.join(os.tmpdir(), "eim-no-such-dir", "python3");
      if (isWin) {
        const check = await testRunner.runAndCapture(
          `& "${pathToEIM}" --do-not-track true install --python-executable "${missingPython}"`,
          "EIM_DONE_MISSING_PYTHON"
        );
        expect(check.output, "Missing error for a non-existing interpreter").to.include(
          "Python interpreter not found"
        );
        return;
      }
      await testRunner.start();
      testRunner.callEIM(pathToEIM, ["install", "--python-executable", missingPython]);
      const rejected = await testRunner.waitForOutput("Python interpreter not found");
      expect(rejected, "Missing error for a non-existing interpreter").to.be.true;
    });

    it("5- should stop without fallback when --python-executable is not Python", async function () {
      this.timeout(60000);
      logger.info(`Starting test - failing python executable`);
      const tempDir = fs.mkdtempSync(path.join(os.tmpdir(), "eim-python-"));
      const fakePython = path.join(tempDir, isWin ? "python.exe" : "python3");
      fs.writeFileSync(fakePython, "not a python interpreter");
      const installPath = path.join(tempDir, "install");
      try {
        if (isWin) {
          const check = await testRunner.runAndCapture(
            `& "${pathToEIM}" --do-not-track true install -n true -p "${installPath}" --python-executable "${fakePython}"`,
            "EIM_DONE_FAKE_PYTHON",
            50000
          );
          expect(check.output).to.include("Using the selected Python interpreter");
          expect(check.output).to.include("[FAIL]");
          expect(check.output).to.include("EIM does not try another Python interpreter");
          return;
        }
        await testRunner.start();
        testRunner.callEIM(pathToEIM, [
          "install", "-n", "true", "-p", installPath, "--python-executable", fakePython,
        ]);
        const noFallback = await testRunner.waitForOutput(
          "EIM does not try another Python interpreter",
          50000
        );
        expect(noFallback, "Missing no-fallback message").to.be.true;
        expect(testRunner.output).to.include("Using the selected Python interpreter");
        expect(testRunner.output).to.include("[FAIL]");
      } finally {
        fs.rmSync(tempDir, { recursive: true, force: true });
      }
    });
  });
}
