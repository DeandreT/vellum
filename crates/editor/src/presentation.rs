use ir::{FormField, Invalid, OperatorForm};

use crate::{EditError, Editor, Mutation};

/// A title and the first field are committed together. One edit never leaves
/// an empty or partially rebound presentation in the template.
pub enum PresentationEdit {
    Save {
        title: String,
        index: Option<usize>,
        field: FormField,
    },
    Rename(String),
    Move {
        from: usize,
        to: usize,
    },
    Delete(usize),
    Remove,
}

impl Editor {
    pub fn edit_presentation(&mut self, edit: PresentationEdit) -> Result<(), EditError> {
        let mut next = self.template.operator_form.clone();
        let missing = || Invalid::Form("select an existing presentation field");
        match edit {
            PresentationEdit::Save {
                title,
                index,
                field,
            } => {
                let form = next.get_or_insert_with(|| OperatorForm {
                    title: String::new(),
                    fields: Vec::new(),
                });
                form.title = title;
                if let Some(i) = index {
                    *form.fields.get_mut(i).ok_or_else(missing)? = field;
                } else {
                    form.fields.push(field);
                }
            }
            PresentationEdit::Rename(title) => next.as_mut().ok_or_else(missing)?.title = title,
            PresentationEdit::Move { from, to } => {
                let fields = &mut next.as_mut().ok_or_else(missing)?.fields;
                if from >= fields.len() || to >= fields.len() {
                    return Err(missing().into());
                }
                let field = fields.remove(from);
                fields.insert(to, field);
            }
            PresentationEdit::Delete(index) => {
                let fields = &mut next.as_mut().ok_or_else(missing)?.fields;
                if index >= fields.len() {
                    return Err(missing().into());
                }
                fields.remove(index);
                if fields.is_empty() {
                    next = None;
                }
            }
            PresentationEdit::Remove => next = None,
        }
        if next == self.template.operator_form {
            return Ok(());
        }
        self.commit(vec![Mutation::Presentation(next)], self.selection.clone())
    }
}
