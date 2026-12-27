;; Original PCBCraft read fixture component (built by scripts/build-plugin-fixtures.py).
;; World: craft:plugin@0.2.0 command-plugin
;; Entry: inspect-sheet (effect: read)
;; Steps:
;;   1. control.progress(0.5, "Reading sheet")
;;   2. commands.run("schematic.inspect_sheet", "{}") -> returned directly
(component
  (import "craft:plugin/types@0.2.0" (instance $types
    (export "json" (type (eq string)))
    (export "command-failure" (type (record (field "command" string) (field "reason" string))))
    (export "field-failure" (type (record (field "field" string) (field "reason" string))))
    (export "plugin-error" (type (variant
      (case "permission-denied" string)
      (case "command-failed" (type "command-failure"))
      (case "limit-exceeded" string)
      (case "invalid-manifest" (type "field-failure"))
      (case "invalid-input" (type "field-failure"))
      (case "trap" string)
      (case "cancelled")
      (case "unsupported" string))))))
  (import "craft:plugin/commands@0.2.0" (instance $commands
    (export "run" (func (param "command" string) (param "args" string)
                        (result (result string (error (type "plugin-error"))))))))
  (import "craft:plugin/control@0.2.0" (instance $control
    (export "progress" (func (param "fraction" f32) (param "message" string)))))
  (export "craft:plugin/entry@0.2.0" (instance
    (export "execute" (func (param "entry" string) (param "params" string)
                            (result (result string (error (type "plugin-error")))))))))
