# frozen_string_literal: true

Gem::Specification.new do |spec|
  spec.name          = "twinpencils-core"
  spec.version       = "0.28.0"
  spec.authors       = ["SameMathCo / TwinPencils Core Contributors"]
  spec.summary       = "Zero-dependency Ruby Fiddle bindings for TwinPencils Core (in-repo, unpublished)."
  spec.description   = "Calls libtwinpencils_ffi via stdlib Fiddle pointer-ABI dispatch (twinpencils_call_json)."
  spec.license       = "Apache-2.0"
  spec.required_ruby_version = ">= 2.6"

  spec.metadata["allowed_push_host"] = "http://localhost"
  spec.files = Dir["lib/**/*.rb", "README.md", "LICENSE", "NOTICE"]
  spec.require_paths = ["lib"]
end
