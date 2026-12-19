;; Original PCBCraft two-edit fixture component (built by scripts/build-plugin-fixtures.py).
;; World: craft:plugin@0.2.0 command-plugin
;; Entry: rename-and-place (effect: edit)
;; Steps:
;;   1. control.progress(0.25, "Renaming project")
;;   2. commands.run("project.rename", "{\"name\":\"Plugin Renamed\"}") -> reads scratch `revision`
;;   3. control.progress(0.75, "Placing symbol")
;;   4. commands.run("schematic.place_symbol", "{\"definition\":\"resistor\",\"x_nm\":0,\"y_nm\":0,\"expected_revision\":<rev>}")
;;   5. return ok("{\"renamed\":\"Plugin Renamed\",\"placed\":\"resistor\"}")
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
