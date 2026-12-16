//! The manifest limits which methods a live instance can export. Even
//! trusted user scripts cannot discover or invoke a private method.
use sumi_bundle::{Caller as Policy, Manifest, ValueType};
use sumi_proto::app::{
    action::{Call, Caller, Method, Type},
    control::ResultCode as Code,
};
fn kind(t: ValueType) -> Type {
    match t {
        ValueType::Unit => Type::Unit,
        ValueType::Boolean => Type::Boolean,
        ValueType::Integer => Type::Integer,
        ValueType::String => Type::String,
        ValueType::Document => Type::Document,
    }
}
pub fn descriptor(manifest: &Manifest, name: &str) -> Option<Method> {
    let m = manifest.actions.get(name)?;
    let method = Method {
        name: name.into(),
        policy: match m.caller {
            Policy::Private => Caller::Private,
            Policy::Public => Caller::Public,
            Policy::User => Caller::User,
        },
        arguments: m.arguments.iter().copied().map(kind).collect(),
        result: kind(m.result),
    };
    method.valid().then_some(method)
}
pub fn validate(manifest: &Manifest, caller: Caller, q: &Call) -> Result<Method, Code> {
    let m = descriptor(manifest, &q.name)
        .filter(|m| m.policy.permits(caller))
        .ok_or(Code::Denied)?;
    if !m.accepts(caller, q) {
        return Err(Code::Unsupported);
    }
    Ok(m)
}
pub struct Exports(Vec<Method>);
impl Exports {
    pub fn register(manifest: &Manifest, methods: Vec<Method>) -> Result<Self, Code> {
        if methods.windows(2).any(|p| p[0].name >= p[1].name)
            || methods
                .iter()
                .any(|m| descriptor(manifest, &m.name).as_ref() != Some(m))
        {
            return Err(Code::Denied);
        }
        Ok(Self(methods))
    }
    pub fn discover(&self, caller: Caller) -> impl Iterator<Item = &Method> {
        self.0.iter().filter(move |m| m.policy.permits(caller))
    }
    pub fn supports(&self, caller: Caller, m: &Method) -> bool {
        self.discover(caller).any(|candidate| candidate == m)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use sumi_proto::app::action::Value;
    fn manifest() -> Manifest {
        Manifest::parse(format!("{}\n[actions.zoom]\ndescription = \"Set zoom\"\narguments = [\"integer\"]\nresult = \"boolean\"\ncaller = \"user\"\n",include_str!("../../sumi-bundle/fixtures/Notes.app/app.toml")).as_bytes()).unwrap()
    }
    #[test]
    fn discovery_filters_hidden_and_unregistered_actions() {
        let m = manifest();
        let zoom = descriptor(&m, "zoom").unwrap();
        let hidden = descriptor(&m, "new-document").unwrap();
        let e = Exports::register(&m, vec![hidden.clone(), zoom.clone()]).unwrap();
        assert_eq!(e.discover(Caller::Public).count(), 0);
        assert_eq!(e.discover(Caller::User).collect::<Vec<_>>(), [&zoom]);
        assert!(
            !Exports::register(&m, vec![hidden])
                .unwrap()
                .supports(Caller::User, &zoom)
        );
    }
    #[test]
    fn registration_cannot_promote_a_private_command_or_change_a_result() {
        let m = manifest();
        let mut hidden = descriptor(&m, "new-document").unwrap();
        hidden.policy = Caller::Public;
        assert!(Exports::register(&m, vec![hidden]).is_err());
        let mut zoom = descriptor(&m, "zoom").unwrap();
        zoom.result = Type::Integer;
        assert!(Exports::register(&m, vec![zoom]).is_err());
    }
    #[test]
    fn invocation_rechecks_authority_and_type_without_coercion() {
        let m = manifest();
        let mut q = Call {
            name: "zoom".into(),
            arguments: vec![Value::Integer(3)],
        };
        assert_eq!(validate(&m, Caller::Public, &q), Err(Code::Denied));
        assert_eq!(
            validate(&m, Caller::User, &q).unwrap().result,
            Type::Boolean
        );
        q.arguments[0] = Value::String("3".into());
        assert_eq!(validate(&m, Caller::User, &q), Err(Code::Unsupported));
        for name in ["new-document", "delete", "open-menu"] {
            q.name = name.into();
            assert_eq!(validate(&m, Caller::User, &q), Err(Code::Denied));
        }
    }
}
