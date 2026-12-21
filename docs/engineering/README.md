# Sumi Engineering Handbook

To repeat a graphics measurement, first establish what the original run
held constant.

1. Read the [Stage 1 comparison method](../graphics-stage1.md#comparison-method)
   and select a workload.
2. Check the [integration test environment](../graphics-validation.md)
   and follow its [reproduction procedure](../graphics-validation.md#reproducing-the-results)
   for the integration checks.
3. Compare observations with the corresponding report. Review the
   [limits of the Stage 1 measurements](../graphics-stage1.md#correlation-and-limits)
   before comparing across runs.

## File recovery

[Interrupt a file replacement and check every reopened image](kurafs/file-recovery.md).

## Networking

[Run the guest network checks and read their verdict](networking/guest-network-checks.md).

[All Sumi documentation](../README.md)
